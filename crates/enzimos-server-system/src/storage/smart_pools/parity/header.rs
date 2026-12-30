//! Event counts of running arrays. mdadm also reads the live bitmap, whose
//! page can change while dm-integrity is computing its checksum.
use super::super::records::{ParityTier, TierKind};
use super::*;
use std::sync::mpsc;

#[repr(align(4096))]
struct Header([u8; 4096]);

fn read(name: String) -> Result<mpsc::Receiver<Result<Header>>> {
    let guard =
        super::super::linux::try_reserve_probe(&format!("md-header-{name}")).map_err(|_| slow())?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let mut block = Header([0; 4096]);
            let result = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECT)
                .open(format!("/dev/mapper/{name}"))
                .and_then(|f| f.read_exact_at(&mut block.0, 4096))
                .map(|()| block)
                .map_err(unavailable);
            drop(guard);
            let _ = tx.send(result);
        })
        .map_err(unavailable)?;
    Ok(rx)
}

struct Array<'a> {
    uuid: &'a str,
    level: u32,
    offset: u64,
    members: &'a [ParityMember],
    tier: u32,
}

/// Linux md_p.h: the disk is filled only up to an offset, or fills in for
/// another one in the same slot.
pub(super) const OFFSET: u32 = 2;
pub(super) const REPLACEMENT: u32 = 16;

pub(super) struct Roles {
    pub events: u64,
    pub dev: usize,
    pub active: Vec<(usize, usize)>,
    pub features: u32,
    /// A write was under way when the array last saved its state.
    pub dirty: bool,
}

pub(super) fn roles(name: String, set: &ParitySet) -> Result<Roles> {
    all_roles(vec![Ok(name)], set).remove(0)
}

/// Reads eight disks at a time, so that slow ones don't add up.
pub(super) fn all_roles(names: Vec<Result<String>>, set: &ParitySet) -> Vec<Result<Roles>> {
    let array = Array::base(set);
    let mut names = names.into_iter().peekable();
    let mut all = Vec::new();
    while names.peek().is_some() {
        let end = Instant::now() + Duration::from_secs(10);
        let reads: Vec<_> = names.by_ref().take(8).map(|n| read(n?)).collect();
        all.extend(reads.into_iter().map(|rx| {
            let left = end.saturating_duration_since(Instant::now());
            let (_, roles) = array.decode(rx?.recv_timeout(left).map_err(|_| slow())??)?;
            require(
                roles.features & (4 | 8) == 0,
                "unexpected reshape or bad blocks during replacement",
            )?;
            Ok(roles)
        }));
    }
    all
}

/// Whether every header has these members, and no copy that is under way or
/// still marked as the second one of its slot.
pub(super) fn whole(pool: &str, set: &ParitySet) -> Result<bool> {
    let name = |m: &ParityMember| Ok(dm_name(pool, &m.member_guid, &set.home_id));
    let all = all_roles(set.members.iter().map(name).collect(), set);
    let all = all.into_iter().collect::<Result<Vec<_>>>()?;
    Ok(all.iter().enumerate().all(|(slot, r)| {
        r.active == all[0].active
            && r.active.len() == all.len()
            && r.active.contains(&(r.dev, slot))
            && r.features & (OFFSET | REPLACEMENT) == 0
    }))
}

impl<'a> Array<'a> {
    fn base(set: &'a ParitySet) -> Self {
        Self {
            uuid: &set.md_uuid,
            level: if dual(set) { 6 } else { 5 },
            offset: set.data_offset_sectors,
            members: &set.members,
            tier: 0,
        }
    }

    // Linux md_p.h, mdp_superblock_1. The checksum covers the fixed header
    // and exactly max_dev little-endian roles, including an odd final role.
    fn decode(&self, Header(mut b): Header) -> Result<(Seen, Roles)> {
        let word = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let n = word(220) as usize;
        let checksum = word(216);
        let dev = word(160) as usize;
        let width = self.members.len();
        let features = word(8);
        let bitmap = features & 1 != 0;
        let ppl = features & (1024 | 2048) != 0;
        let full = complete(self.members);
        let long = |at| u64::from(word(at)) | (u64::from(word(at + 4)) << 32);
        let uuid = b[16..32]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| format!("{:08x}", u32::from_be_bytes(*p)))
            .collect::<Vec<_>>()
            .join(":");
        require(
            word(0) == 0xa92b4efc
                && word(4) == 1
                && long(144) == 8
                && long(128) == self.offset
                && uuid == self.uuid
                && word(72) == self.level
                && word(92) as usize == width
                && dev < n
                && n <= (b.len() - 256) / 2
                && (if self.level == 5 {
                    ppl != bitmap && (full || ppl)
                } else {
                    bitmap && !ppl
                }),
            "unexpected running md header",
        )?;
        let active = (0..n)
            .filter_map(|i| {
                let role = u16::from_le_bytes([b[256 + 2 * i], b[257 + 2 * i]]) as usize;
                (role < width).then_some((i, role))
            })
            .collect();
        let seen = Seen {
            count: long(200),
            dirty: long(208) != u64::MAX,
            bad: features & 8 != 0,
        };
        b[216..220].fill(0);
        let sum: u64 = b[..256 + 2 * n]
            .chunks(4)
            .map(|part| {
                let mut bytes = [0; 4];
                bytes[..part.len()].copy_from_slice(part);
                u64::from(u32::from_le_bytes(bytes))
            })
            .sum();
        require(
            (sum as u32).wrapping_add((sum >> 32) as u32) == checksum,
            "invalid running md header checksum",
        )?;
        let (events, dirty) = (seen.count, seen.dirty);
        Ok((
            seen,
            Roles {
                events,
                dev,
                active,
                features,
                dirty,
            },
        ))
    }

    /// md stops updating the header of the old disk once the new one has its slot.
    fn handed_over(&self, new: &Header, slot: usize) -> bool {
        self.decode(Header(new.0)).is_ok_and(|(_, roles)| {
            let mut own = roles.active.iter().filter(|(_, role)| *role == slot);
            own.next() == Some(&(roles.dev, slot)) && own.next().is_none()
        })
    }

    fn events(&self, header: Header, slot: usize, copies: bool) -> Result<Seen> {
        let (seen, roles) = self.decode(header)?;
        let mut active = BTreeSet::new();
        for &(_, r) in &roles.active {
            require(active.insert(r) || copies, "duplicate running md role")?;
        }
        require(
            roles.active.contains(&(roles.dev, slot))
                && (!complete(self.members) || active.len() == self.members.len()),
            "unexpected running md role",
        )?;
        Ok(seen)
    }

    fn sample(&self, pool: &str, home: &str, timeout: Duration) -> Result<Running> {
        let partner = partner::of(home).filter(|_| self.tier == 0);
        let copies = partner.is_some();
        let mut counts = Vec::new();
        for (i, members) in self.members.chunks(8).enumerate() {
            let end = Instant::now() + timeout;
            let mut reads = Vec::new();
            for (j, m) in members.iter().enumerate().filter(|(_, m)| !m.absent.0) {
                let name = span::tier_dm_name(pool, &m.member_guid, home, self.tier);
                reads.push((i * 8 + j, read(name)?));
            }
            for (slot, rx) in reads {
                let left = || end.saturating_duration_since(Instant::now());
                let mut header = rx.recv_timeout(left()).map_err(|_| slow())??;
                if let Some(p) = &partner
                    && p.old == self.members[slot].member_guid
                {
                    // The old disk doesn't depend on whether the new one works.
                    let new = read(p.dm(pool, home)).ok();
                    if let Some(Ok(new)) = new.and_then(|rx| rx.recv_timeout(left()).ok())
                        && self.handed_over(&new, slot)
                    {
                        header = new;
                    }
                }
                counts.push(self.events(header, slot, copies)?);
            }
        }
        Ok(counts)
    }
}

pub(super) fn base(pool: &str, set: &ParitySet, timeout: Duration) -> Result<Running> {
    Array::base(set).sample(pool, &set.home_id, timeout)
}

pub(super) fn tier(
    pool: &str,
    home: &str,
    tier: &ParityTier,
    timeout: Duration,
) -> Result<Running> {
    Array {
        uuid: &tier.md_uuid,
        level: if tier.kind == TierKind::Raid1Mirror {
            1
        } else {
            5
        },
        offset: tier.data_offset_sectors,
        members: &tier.members,
        tier: tier.tier_index,
    }
    .sample(pool, home, timeout)
}

#[test]
fn live_headers_require_the_right_slot_and_an_intact_event_count() {
    let members = ["a", "b", "c"].map(|guid| ParityMember {
        absent: Default::default(),
        member_guid: guid.into(),
        lv_uuid: guid.into(),
        dm_uuid: guid.into(),
        provided_data_sectors: 1031472,
        sector_size: 4096,
        tag_size: 4,
        journal_size: 8 << 20,
        verified: true,
    });
    let array = Array {
        uuid: "eb4e1926:28cef486:643b76ca:0af8a97b",
        level: 5,
        offset: 4096,
        members: &members,
        tier: 0,
    };
    for (bytes, count) in [
        (include_bytes!("fixtures/ppl.bin"), 0),
        (include_bytes!("fixtures/bitmap.bin"), 4),
    ] {
        let seen = array.events(Header(*bytes), 0, false).unwrap();
        assert_eq!(seen.count, count);
        assert!(!seen.dirty && !seen.bad);
        assert!(array.events(Header(*bytes), 1, false).is_err());
        let mut damaged = *bytes;
        damaged[200] ^= 1;
        assert!(array.events(Header(damaged), 0, false).is_err());
        assert!(array.handed_over(&Header(*bytes), 0));
        assert!(!array.handed_over(&Header(*bytes), 1));
    }
}
