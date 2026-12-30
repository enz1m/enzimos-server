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

pub(super) struct Roles {
    pub events: u64,
    pub dev: usize,
    pub active: Vec<(usize, usize)>,
    pub features: u32,
}

pub(super) fn roles(name: String, set: &ParitySet) -> Result<Roles> {
    let block = read(name)?
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| slow())??;
    let array = Array {
        uuid: &set.md_uuid,
        level: if dual(set) { 6 } else { 5 },
        offset: set.data_offset_sectors,
        members: &set.members,
        tier: 0,
    };
    let (_, roles) = array.decode(block)?;
    require(
        roles.features & (4 | 8) == 0,
        "unexpected reshape or bad blocks during replacement",
    )?;
    Ok(roles)
}

impl Array<'_> {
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
        let events = seen.count;
        Ok((
            seen,
            Roles {
                events,
                dev,
                active,
                features,
            },
        ))
    }

    fn events(&self, header: Header, slot: usize) -> Result<Seen> {
        let (seen, roles) = self.decode(header)?;
        let mut active = BTreeSet::new();
        for &(_, r) in &roles.active {
            require(active.insert(r), "duplicate running md role")?;
        }
        require(
            roles.active.contains(&(roles.dev, slot))
                && (!complete(self.members) || active.len() == self.members.len()),
            "unexpected running md role",
        )?;
        Ok(seen)
    }

    fn sample(&self, pool: &str, home: &str, timeout: Duration) -> Result<Running> {
        let mut counts = Vec::new();
        for (i, members) in self.members.chunks(8).enumerate() {
            let end = Instant::now() + timeout;
            let mut reads = Vec::new();
            for (j, m) in members.iter().enumerate().filter(|(_, m)| !m.absent.0) {
                let name = span::tier_dm_name(pool, &m.member_guid, home, self.tier);
                reads.push((i * 8 + j, read(name)?));
            }
            for (slot, rx) in reads {
                let header = rx
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .map_err(|_| slow())??;
                counts.push(self.events(header, slot)?);
            }
        }
        Ok(counts)
    }
}

pub(super) fn base(pool: &str, set: &ParitySet, timeout: Duration) -> Result<Running> {
    Array {
        uuid: &set.md_uuid,
        level: if dual(set) { 6 } else { 5 },
        offset: set.data_offset_sectors,
        members: &set.members,
        tier: 0,
    }
    .sample(pool, &set.home_id, timeout)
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
        let seen = array.events(Header(*bytes), 0).unwrap();
        assert_eq!(seen.count, count);
        assert!(!seen.dirty && !seen.bad);
        assert!(array.events(Header(*bytes), 1).is_err());
        let mut damaged = *bytes;
        damaged[200] ^= 1;
        assert!(array.events(Header(damaged), 0).is_err());
    }
}
