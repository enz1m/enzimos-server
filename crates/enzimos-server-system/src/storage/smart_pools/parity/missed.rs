//! What a disk that comes back has to get again. md marks a part on every disk
//! before it writes there. It takes the mark away on a disk only after that disk
//! wrote its cache out, but the disks don't wait for each other. So the disks
//! that stayed can have fewer marks than the one that went away with its cache,
//! and only all of their marks together are enough.
use super::super::checksums::read_direct;
use super::super::journal::Journal;
use super::super::linux::command;
use super::super::{Layout, Result, require, unavailable};
use super::{ParitySet, rebuild, reshape, span};
use std::collections::BTreeSet;

const BLOCK: u64 = 4096;

/// md's marks as one disk holds them.
#[derive(Debug, PartialEq)]
pub(super) struct Marks {
    /// The count at the last change of the array that this disk took part in.
    pub events: u64,
    /// Saves that a disk missed after this count are marked.
    since: u64,
    pub sectors: u64,
    pub chunk: u32,
    pub parts: BTreeSet<u64>,
    /// md was still rebuilding the parts that it had marked for this disk.
    pub filling: bool,
}

fn number(from: &[u8]) -> u64 {
    from.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b))
}

impl Marks {
    /// From the open volume of a disk in an array that is not running.
    pub fn read(device: &str) -> Result<Self> {
        let head = read_direct(device, BLOCK, BLOCK as usize)?;
        Self::read_map(device, &head)
    }

    fn read_map(device: &str, head: &[u8]) -> Result<Self> {
        let at = BLOCK + number(&head[96..100]) * 512;
        let first = read_direct(device, at, BLOCK as usize)?;
        let len = Self::len(&first)?;
        let map = read_direct(device, at, len)?;
        require(
            first[40..48] == map[40..48] && first[52..56] == map[52..56],
            "the marks changed size",
        )?;
        Self::parse(head, &map)
    }

    fn len(map: &[u8]) -> Result<usize> {
        let (size, chunk) = (number(&map[40..48]), number(&map[52..56]) / 512);
        require(chunk > 0 && size.div_ceil(chunk) < 1 << 24, "invalid marks")?;
        Ok(256 + size.div_ceil(chunk).div_ceil(8) as usize)
    }

    fn parse(head: &[u8], map: &[u8]) -> Result<Self> {
        let events = number(&head[200..208]);
        require(
            head[..4] == 0xa92b_4efc_u32.to_le_bytes()
                && head[8] & 1 == 1
                // While md fills all of a disk, the marks say nothing about it.
                && matches!(head[8] & 0x82, 0 | 0x82)
                && map[..4] == *b"bitm"
                && number(&map[4..8]) == 4
                && map[8..24] == head[16..32]
                && number(&map[48..52]) == 0
                // The two are written one after the other.
                && number(&map[24..32]).abs_diff(events) <= 1,
            "no valid marks on this disk",
        )?;
        // The size in the md member header is in sectors, like bitmap sync_size.
        let sectors = number(&head[80..88]);
        let chunk = number(&map[52..56]) as u32;
        require(
            sectors != 0
                && number(&map[40..48]) == sectors
                && chunk.is_power_of_two()
                && chunk >= 512
                && Self::len(map)? == map.len(),
            "the marks do not cover the member",
        )?;
        let bits = &map[256..];
        let marked = |n: &u64| bits[*n as usize / 8] >> (n % 8) & 1 == 1;
        Ok(Self {
            events,
            since: number(&map[32..40]),
            sectors,
            chunk,
            parts: (0..bits.len() as u64 * 8).filter(marked).collect(),
            filling: head[8] & 2 != 0,
        })
    }

    /// Whether these name all that was saved without a disk of this count.
    pub fn cover(&self, events: u64) -> bool {
        self.since <= events && events <= self.events
    }
}

static UNSAVED: super::Mutex<BTreeSet<String>> = super::Mutex::new(BTreeSet::new());

pub(super) fn note(pool: &str, home: &str, disk: &str) -> String {
    format!("pools/{pool}/parity-return-{home}-{disk}")
}

pub(super) fn start(j: &Journal, path: &str) -> bool {
    UNSAVED.lock().is_ok_and(|set| !set.contains(path))
        && matches!(j.exists(path), Ok(false))
        && j.replace(path, &true).is_ok()
}

pub(super) fn finish(j: &Journal, path: &str) {
    if j.consume(path).is_ok()
        && let Ok(mut set) = UNSAVED.lock()
    {
        set.remove(path);
    }
}

fn agree(mut maps: impl Iterator<Item = Result<Marks>>) -> bool {
    let Some(Ok(first)) = maps.next() else {
        return false;
    };
    !first.filling && maps.all(|m| m.is_ok_and(|m| m == first))
}

// Even read-only assembly can copy one survivor's bitmap over another's.
pub(super) fn before_assembly(
    j: &Journal,
    pool: &str,
    home: &str,
    tier: u32,
    members: &[super::ParityMember],
    args: &[impl AsRef<str>],
) {
    let mut present = Vec::new();
    let mut missing = BTreeSet::new();
    let mut unknown = false;
    for m in members {
        let disk = m.member_guid.as_str();
        let name = span::tier_dm_name(pool, disk, home, tier);
        if !args
            .iter()
            .any(|arg| arg.as_ref().trim_start_matches("/dev/mapper/") == name)
        {
            missing.insert(disk);
            continue;
        }
        let dev = format!("/dev/mapper/{name}");
        let Some(head) = read_direct(&dev, BLOCK, BLOCK as usize)
            .ok()
            .filter(|h| h[..4] == 0xa92b_4efc_u32.to_le_bytes())
        else {
            unknown = true;
            missing.insert(disk);
            continue;
        };
        present.push((disk, dev, number(&head[200..208]), head));
    }
    let newest = present.iter().map(|(_, _, n, _)| *n).max();
    let mut survivors = Vec::new();
    for (disk, dev, count, head) in &present {
        if Some(*count) == newest {
            survivors.push((dev, head));
        } else {
            missing.insert(*disk);
        }
    }
    if missing.is_empty()
        || (!unknown
            && agree(
                survivors
                    .into_iter()
                    .map(|(dev, head)| Marks::read_map(dev, head)),
            ))
    {
        return;
    }
    for disk in missing {
        let path = note(pool, home, disk);
        if let Err(e) = j.replace(&path, &true) {
            tracing::warn!(pool, home, disk, %e, "could not save the need for a full copy");
            if let Ok(mut set) = UNSAVED.lock() {
                set.insert(path);
            }
        }
    }
}

/// Unmounts a set that nobody uses any more and leaves only its running arrays.
/// Returns whether one of them was still being resynced.
pub(super) fn let_go(
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    sound: impl Fn() -> Result<()>,
) -> Result<bool> {
    let cache = (layout.cache_attachments.iter()).find(|c| c.home_id == set.home_id);
    let healthy = || {
        super::healthy(pool, set, false, true)?;
        super::no_mismatches(pool, set)?;
        sound()
    };
    // The names are short, so nothing is changed before all of it is known to be ours.
    healthy()?;
    if let Some(cache) = cache {
        super::super::cache_replace::recorded(pool, layout, cache)?;
    }
    let mut resyncing = false;
    for md in &span::all_tier_md_paths(pool, set) {
        require(
            reshape::sys(md, "consistency_policy")? == "bitmap"
                && !reshape::sys(md, "array_state")?.starts_with("read"),
            "the arrays don't mark what is saved",
        )?;
        match reshape::sys(md, "sync_action")?.as_str() {
            "idle" => (),
            // It goes on with what is still marked.
            "resync" => resyncing = true,
            "check" => drop(command("mdadm", &["--action=idle", md])?),
            "recover" | "frozen" if super::partner::beside(set).is_some() => {
                reshape::live::freeze(md)?;
            }
            _ => return Err(super::invalid("the arrays are being changed")),
        }
    }
    super::freeze_mount_readonly(pool, set)?;
    let dir = super::mount_path(pool, &set.home_id);
    super::super::guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
    require(
        !super::super::linux::in_use(&set.fs_uuid)?,
        "the files are still in use",
    )?;
    if cache.is_some() {
        super::super::ssd_tier::stop_cache_kernel_stack_strict(pool, &set.home_id)?;
    }
    for (volume, _) in super::mappings(pool, set) {
        std::fs::File::open(format!("/dev/mapper/{volume}"))
            .and_then(|f| f.sync_all())
            .map_err(unavailable)?;
    }
    healthy()?;
    Ok(resyncing)
}

/// Stops the arrays. The volumes stay open, because they remember the errors of
/// their disks.
pub(super) fn stop(
    pool: &str,
    set: &ParitySet,
    resyncing: bool,
    sound: impl Fn() -> Result<()>,
) -> Result<()> {
    let uuids = std::iter::once(&set.md_uuid).chain(set.extra_tiers.iter().map(|t| &t.md_uuid));
    for ((tier, members), uuid) in set.groups().zip(uuids) {
        let name =
            |m: &super::ParityMember| span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
        let copy = super::partner::beside(set).filter(|_| tier == 0);
        let volumes = members.iter().chain(copy.iter().map(|p| &p.new));
        super::super::guard::verified_md_stop(
            &span::tier_md_path(pool, &set.home_id, tier),
            Some(uuid),
            &volumes.map(name).collect(),
        )?;
    }
    sound()?;
    let mut headers = vec![super::header::base(pool, set, super::OPEN_TIMEOUT)?];
    for tier in &set.extra_tiers {
        headers.push(super::header::tier(
            pool,
            &set.home_id,
            tier,
            super::OPEN_TIMEOUT,
        )?);
    }
    require(
        headers.iter().all(|h| stopped_together(h, resyncing)),
        "the disks did not stop together",
    )
}

/// A disk that md gave up at the very end has a lower count than the others.
fn stopped_together(headers: &[super::Seen], resyncing: bool) -> bool {
    headers
        .iter()
        .all(|h| h.count == headers[0].count && !h.bad && (!h.dirty || resyncing))
}

pub(super) struct Joined {
    md: String,
    devices: Vec<String>,
    marks: Marks,
}

/// Assembly copies the first bitmap page to every member, even read-only.
/// Collect all tiers before starting the first one.
pub(super) fn collect(pool: &str, set: &ParitySet, disks: &[super::Member]) -> Result<Vec<Joined>> {
    require(!super::opened(pool, set)?, "array already assembled")?;
    let mut joined = Vec::new();
    for (tier, members) in set.groups() {
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        let mut devices = Vec::new();
        for m in members {
            require(!m.absent.0, "missing member")?;
            let name = super::open_closed(pool, set, disks, extra, m)?;
            devices.push(format!("/dev/mapper/{name}"));
        }
        let maps = devices
            .iter()
            .map(|d| Marks::read(d))
            .collect::<Result<Vec<_>>>()?;
        joined.push(Joined {
            md: span::tier_md_path(pool, &set.home_id, tier),
            devices,
            marks: join(maps)?,
        });
    }
    Ok(joined)
}

fn join(mut maps: Vec<Marks>) -> Result<Marks> {
    let oldest = maps
        .iter()
        .map(|m| m.events)
        .min()
        .ok_or_else(|| super::invalid("no marks"))?;
    let mut all = maps.pop().unwrap();
    // md can write the next event to only some disks before a cut. Even
    // then each bitmap must still cover the oldest member.
    for m in maps.iter().chain([&all]) {
        require(
            !m.filling
                && m.chunk == all.chunk
                && m.sectors == all.sectors
                && m.events - oldest <= 1
                && m.cover(oldest),
            "the disks do not agree on the last save",
        )?;
    }
    for m in maps {
        all.parts.extend(m.parts);
    }
    Ok(all)
}

pub(super) fn install(joined: Vec<Joined>) -> Result<()> {
    for Joined { md, devices, marks } in joined {
        require(
            reshape::sys(&md, "array_state")? == "readonly"
                && reshape::sys(&md, "degraded")? == "0"
                && reshape::sys(&md, "raid_disks")? == devices.len().to_string()
                && reshape::sys(&md, "component_size")? == (marks.sectors / 2).to_string()
                && reshape::sys(&md, "bitmap/chunksize")? == marks.chunk.to_string(),
            "the array is not complete and read-only",
        )?;
        set_bits(&md, &marks.parts, false)?;
        for dev in devices {
            let path = std::fs::canonicalize(&dev).map_err(unavailable)?;
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| super::invalid("missing member"))?;
            require(
                reshape::sys(&md, &format!("dev-{name}/state"))?
                    .split(',')
                    .any(|s| s == "in_sync"),
                "member not in sync",
            )?;
            std::fs::File::open(&dev)
                .and_then(|f| f.sync_all())
                .map_err(unavailable)?;
            require(
                Marks::read(&dev)?.parts.is_superset(&marks.parts),
                "missing saved marks",
            )?;
        }
    }
    Ok(())
}

fn set_bits(md: &str, parts: &BTreeSet<u64>, adding: bool) -> Result<()> {
    if parts.is_empty() {
        return Ok(());
    }
    let write = |key: &str, value: &str| {
        let path = rebuild::sysfs(md, key)?;
        std::fs::write(path, value).map_err(unavailable)
    };
    write("sync_action", "frozen")?;
    let list: Vec<_> = parts.iter().map(u64::to_string).collect();
    let marked = (list.chunks(200)).try_for_each(|c| write("bitmap_set_bits", &c.join(" ")));
    // md now takes the array for one that was cut off, and would refuse to start
    // it with a disk missing. Its disks don't say so yet.
    let clean = if adding {
        write("resync_start", "none")
    } else {
        Ok(())
    };
    write("sync_action", "idle")?;
    marked.and(clean)
}

/// Has md rebuild these parts of the disk that is added next. The array is
/// running with only the `others`, and nobody uses it.
pub(super) fn mark(
    md: &str,
    others: &[String],
    parts: &BTreeSet<u64>,
    sectors: u64,
    chunk: u32,
) -> Result<()> {
    set_bits(md, parts, true)?;
    // They have to be there also after a power cut from here on.
    for device in others {
        let saved = Marks::read(device)?;
        let kept =
            saved.sectors == sectors && saved.chunk == chunk && saved.parts.is_superset(parts);
        require(kept, "the marks were not saved")?;
    }
    Ok(())
}

#[test]
fn a_disk_tells_which_parts_it_can_have_lost() {
    let mut head = vec![0; BLOCK as usize];
    head[..4].copy_from_slice(&0xa92b_4efc_u32.to_le_bytes());
    head[8] = 1;
    head[16..32].fill(7);
    head[200] = 90;
    let mut map = vec![0; 256 + 2];
    map[..4].copy_from_slice(b"bitm");
    map[4] = 4;
    map[8..24].fill(7);
    map[24] = 90;
    map[32] = 80;
    // Ten parts of 64 MiB, and the last one is not full.
    map[40..48].copy_from_slice(&(9 * 131_072 + 8_u64).to_le_bytes());
    map[52..56].copy_from_slice(&(64_u32 << 20).to_le_bytes());
    (map[256], map[257]) = (0b1000_0001, 0b10);

    head[80..88].copy_from_slice(&map[40..48]);
    let mut short = map.clone();
    short[40..48].copy_from_slice(&(8 * 131_072_u64).to_le_bytes());
    assert!(Marks::parse(&head, &short[..257]).is_err());
    let marks = Marks::parse(&head, &map).unwrap();
    assert_eq!(marks.parts, BTreeSet::from([0, 7, 9]));
    assert!(marks.cover(80) && marks.cover(90));
    assert!(!marks.cover(79) && !marks.cover(91));

    for (features, filling) in [(0x83, Some(true)), (3, None), (0, None)] {
        let mut head = head.clone();
        head[8] = features;
        assert_eq!(Marks::parse(&head, &map).ok().map(|m| m.filling), filling);
    }
    // Of another array, out of date, or far from the array's own count.
    for (at, other) in [(8, 1), (48, 2), (24, 80)] {
        let mut map = map.clone();
        map[at] = other;
        assert!(Marks::parse(&head, &map).is_err());
    }
}

#[test]
fn the_oldest_member_must_still_be_covered() {
    let map = |events, since, part| Marks {
        events,
        since,
        sectors: 4096,
        chunk: 4096,
        parts: BTreeSet::from([part]),
        filling: false,
    };
    assert!(agree([Ok(map(9, 8, 7)), Ok(map(9, 8, 7))].into_iter()));
    assert!(!agree([Err(super::invalid("missing marks"))].into_iter()));
    assert!(!agree([Ok(map(9, 8, 7)), Ok(map(9, 8, 0))].into_iter()));
    assert!(!agree(
        [Ok(Marks {
            filling: true,
            ..map(9, 8, 7)
        })]
        .into_iter()
    ));
    assert_eq!(
        join(vec![map(9, 8, 7), map(10, 9, 0)]).unwrap().parts,
        BTreeSet::from([0, 7])
    );
    assert!(join(vec![map(9, 8, 7), map(10, 10, 0)]).is_err());
    assert!(join(vec![map(9, 8, 7), map(11, 9, 0)]).is_err());
}

#[test]
fn arrays_count_as_stopped_only_with_all_disks_alike() {
    let seen = |count, dirty, bad| super::Seen { count, dirty, bad };
    let good = seen(8, false, false);
    assert!(stopped_together(&[good, good, good], false));
    assert!(!stopped_together(&[good, seen(7, false, false)], false));
    assert!(!stopped_together(&[good, seen(8, false, true)], false));
    let cut = seen(8, true, false);
    assert!(!stopped_together(&[cut, cut], false));
    assert!(stopped_together(&[cut, cut], true));
}
