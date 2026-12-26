//! Btrfs turns a whole file system read-only when its own records run out of
//! room in the middle of a change, and its checks miss the records that come
//! with writing to files shared with snapshots. A quota over all folders and
//! snapshots keeps the last disk space free of files, for those records and
//! for clearing. It also stops every writer, whoever it is, while the room for
//! records is low. Deleting always works.
use super::linux::command;
use super::writers::extents::take;
use super::{IntentMount, Result, growth::allocation, invalid, unavailable};
use linux_raw_sys::btrfs as sys;
use linux_raw_sys::ioctl;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
/// The group that all folders and snapshots are in: level 1, number 1.
const GROUP: u64 = (1 << 48) | 1;
/// A limit below any real use. Only deleting works with it.
const STOP: u64 = MIB;
/// A piece of disk too small for a new chunk.
const SCRAP: u64 = 32 * MIB;
/// The room that stays for clearing when writing has stopped.
const CLEARING: u64 = 48 * MIB;
/// Clearing a chunk with more references than this takes too long.
const MOST_REFS: u64 = 60_000;

/// Changes to a limit read and write it in two steps.
static LIMIT: Mutex<()> = Mutex::new(());

/// The space of one mounted file system, as the kernel has it in memory.
#[derive(Clone, Debug)]
struct Space {
    ids: Vec<u64>,
    size: Vec<u64>,
    unallocated: Vec<u64>,
    data_copies: u64,
    record_copies: u64,
    data_chunk: u64,
    /// Free inside the chunks for files and in those for records.
    files: u64,
    records: u64,
    reserve: u64,
}

impl Space {
    fn read(dir: &File) -> Result<(String, Self)> {
        let info = super::writers::recent::fs_info(dir)?;
        let uuid = name(&info.fsid);
        let devices = devices(dir, info.max_id)?;
        let size: Vec<u64> = devices.iter().map(|d| d.total_bytes).collect();
        let read = |key: &str| allocation(&uuid, key);
        let copies = |kind: &str| -> Result<u64> {
            let total = read(&format!("{kind}/total_bytes"))?;
            Ok((read(&format!("{kind}/disk_total"))? / total.max(1)).clamp(1, 3))
        };
        let free = |kind: &str| -> Result<u64> {
            let mut left = read(&format!("{kind}/total_bytes"))?;
            for key in ["bytes_used", "bytes_pinned", "bytes_reserved"] {
                left = left.saturating_sub(read(&format!("{kind}/{key}"))?);
            }
            Ok(left)
        };
        let space = Self {
            data_copies: copies("data")?,
            record_copies: copies("metadata")?,
            // No device gives more than 1 GiB to a chunk.
            data_chunk: read("data/chunk_size")?
                .min(size.iter().sum::<u64>() / 10)
                .min(1 << 30),
            files: free("data")?,
            records: free("metadata")?,
            reserve: read("global_rsv_size")?,
            ids: devices.iter().map(|d| d.devid).collect(),
            unallocated: devices
                .iter()
                .map(|d| d.total_bytes.saturating_sub(d.bytes_used))
                .collect(),
            size,
        };
        Ok((uuid, space))
    }

    /// What new chunks for records could hold.
    fn growable(&self) -> u64 {
        fitting(&self.unallocated, self.record_copies)
    }

    fn room(&self) -> u64 {
        self.records + self.growable()
    }

    /// How much disk space files leave alone, before copies.
    fn held(&self) -> u64 {
        (fitting(&self.size, self.record_copies) / 50).clamp(256 * MIB, 4 << 30)
    }

    /// With less room than this, a change under way might not fit any more.
    fn least(&self) -> u64 {
        64 * MIB + self.reserve / 2
    }

    /// Writing stops while a chunk can still be cleared.
    fn stop_at(&self) -> u64 {
        self.least() + CLEARING
    }

    /// The device that keeps records from growing, and the space that files on
    /// it could move to. Records need two devices, files only one.
    fn tightest(&self) -> Option<(u64, u64)> {
        if self.data_copies > 1 || self.record_copies < 2 || self.ids.len() < 2 {
            return None;
        }
        let (n, least) = self
            .unallocated
            .iter()
            .enumerate()
            .min_by_key(|(_, free)| **free)?;
        Some((self.ids[n], self.unallocated.iter().sum::<u64>() - least))
    }

    /// How much more files may take. The kernel puts each new chunk on the
    /// devices with the most space. Once records can only grow as far as one
    /// small device allows, files may still have what is left on the others.
    fn allowance(&self) -> u64 {
        let chunk = self.data_chunk * self.data_copies / self.record_copies;
        let held = self.held();
        let least = held.saturating_sub(chunk / 2).max(held / 2).max(256 * MIB);
        let mut left = self.unallocated.clone();
        let on = left.len().min(self.data_copies as usize);
        let most = left.iter().sum::<u64>() / self.data_copies;
        // In at most a few thousand steps, however large the disks are.
        let step = self.data_chunk.max(MIB) * (most / self.data_chunk.max(MIB) / 4096).max(1);
        let mut more = 0;
        loop {
            let before = fitting(&left, self.record_copies);
            left.sort_unstable_by(|a, b| b.cmp(a));
            let each = step * self.data_copies / on.max(1) as u64;
            if left[..on].last().is_none_or(|&n| n < each) {
                break;
            }
            left[..on].iter_mut().for_each(|n| *n -= each);
            let after = fitting(&left, self.record_copies);
            if after < least && after < before {
                break;
            }
            more += step;
        }
        self.files + more
    }

    /// The limit to set next, or None if the one there is will do.
    fn limit(&self, used: u64, now: Option<u64>) -> Option<u64> {
        let stopped = now == Some(STOP);
        let enough = self.stop_at() + if stopped { 32 * MIB } else { 0 };
        if self.room() < enough {
            return (!stopped).then_some(STOP);
        }
        let allowed = self.allowance();
        let next = used + allowed;
        let left = now.map_or(u64::MAX, |n| n.saturating_sub(used));
        // Each change is written to the disks, so small ones wait.
        let slack = if allowed.min(left) > 8 << 30 {
            allowed / 8
        } else {
            32 * MIB
        };
        (stopped || left.abs_diff(allowed) > slack).then_some(next)
    }
}

fn devices(dir: &File, max_id: u64) -> Result<Vec<sys::btrfs_ioctl_dev_info_args>> {
    let mut out = Vec::new();
    for devid in 0..=max_id {
        let mut dev = zeroed::<sys::btrfs_ioctl_dev_info_args>();
        dev.devid = devid;
        match control(dir, ioctl::BTRFS_IOC_DEV_INFO, &mut dev) {
            Err(e) if e.raw_os_error() == Some(libc::ENODEV) => continue,
            done => done.map_err(unavailable)?,
        }
        out.push(dev);
    }
    Ok(out)
}

fn name(fsid: &[u8; 16]) -> String {
    let hex: String = fsid.iter().map(|b| format!("{b:02x}")).collect();
    [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ]
    .join("-")
}

/// What fits on these devices with every copy on another one.
fn fitting(free: &[u64], copies: u64) -> u64 {
    let mut free: Vec<u64> = free
        .iter()
        .map(|&n| if n < SCRAP { 0 } else { n })
        .collect();
    free.sort_unstable_by(|a, b| b.cmp(a));
    let sum: u64 = free.iter().sum();
    if (free.len() as u64) < copies {
        return sum / copies;
    }
    (0..copies)
        .map(|k| (sum - free.iter().take(k as usize).sum::<u64>()) / (copies - k))
        .min()
        .unwrap_or(0)
}

#[allow(unsafe_code, reason = "Btrfs arguments are integers and arrays")]
fn zeroed<T: Copy>() -> T {
    // SAFETY: Used only for the kernel's Btrfs structures, which consist of
    // integers and arrays of integers, for which zero is valid.
    unsafe { std::mem::zeroed() }
}

/// Reads what the file system has between these places of its only device.
/// What is wrong there is counted and reported like any other damage.
pub(super) fn read_again(root: &str, from: u64, to: u64) -> Result<()> {
    let dir = File::open(root).map_err(unavailable)?;
    let mut args = zeroed::<sys::btrfs_ioctl_scrub_args>();
    (args.devid, args.start, args.end) = (1, from, to);
    args.flags = u64::from(sys::BTRFS_SCRUB_READONLY);
    control(&dir, ioctl::BTRFS_IOC_SCRUB, &mut args).map_err(unavailable)
}

#[allow(unsafe_code, reason = "Btrfs is controlled with fixed-size arguments")]
fn control<T>(dir: &File, request: u32, arg: &mut T) -> std::io::Result<()> {
    debug_assert_eq!(size_of::<T>(), (request >> 16 & 0x3fff) as usize);
    // SAFETY: The size encoded in the request is that of the exclusively
    // borrowed argument, and the directory stays open during the call.
    let rc = unsafe { libc::ioctl(dir.as_raw_fd(), request as _, std::ptr::from_mut(arg)) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

type Key = (u64, u32, u64);

/// Visits the records of a tree between two keys until told to stop.
fn walk(
    dir: &File,
    tree: u32,
    from: Key,
    to: Key,
    mut visit: impl FnMut(Key, &[u8]) -> Result<bool>,
) -> Result<()> {
    type Header = sys::btrfs_ioctl_search_header;
    let mut next = from;
    loop {
        let mut args = zeroed::<sys::btrfs_ioctl_search_args>();
        args.key.tree_id = tree.into();
        (
            args.key.min_objectid,
            args.key.min_type,
            args.key.min_offset,
        ) = next;
        (
            args.key.max_objectid,
            args.key.max_type,
            args.key.max_offset,
        ) = to;
        args.key.max_transid = u64::MAX;
        args.key.nr_items = u32::MAX;
        control(dir, ioctl::BTRFS_IOC_TREE_SEARCH, &mut args).map_err(unavailable)?;
        if args.key.nr_items == 0 {
            return Ok(());
        }
        let page = args.buf.map(|c| c as u8);
        let mut buf = &page[..];
        let mut last = next;
        for _ in 0..args.key.nr_items {
            last = (
                u64::from_ne_bytes(take(buf, offset_of!(Header, objectid))?),
                u32::from_ne_bytes(take(buf, offset_of!(Header, type_))?),
                u64::from_ne_bytes(take(buf, offset_of!(Header, offset))?),
            );
            let len = u32::from_ne_bytes(take(buf, offset_of!(Header, len))?) as usize;
            let item = buf
                .get(size_of::<Header>()..size_of::<Header>() + len)
                .ok_or_else(|| invalid("truncated Btrfs record"))?;
            if !visit(last, item)? {
                return Ok(());
            }
            buf = &buf[size_of::<Header>() + len..];
        }
        next = match last {
            (object, kind, u64::MAX) => (object, kind + 1, 0),
            (object, kind, offset) => (object, kind, offset + 1),
        };
        if last < from || next > to {
            return Ok(());
        }
    }
}

struct Chunk {
    start: u64,
    len: u64,
    used: u64,
}

fn data_chunks(dir: &File) -> Result<Vec<Chunk>> {
    type Item = sys::btrfs_block_group_item;
    let mut out = Vec::new();
    let (from, to) = ((0, 0, 0), (u64::MAX, u32::MAX, u64::MAX));
    let tree = sys::BTRFS_BLOCK_GROUP_TREE_OBJECTID;
    walk(dir, tree, from, to, |(start, kind, len), item| {
        let word = |at| take(item, at).map(u64::from_le_bytes);
        if kind == sys::BTRFS_BLOCK_GROUP_ITEM_KEY && word(offset_of!(Item, flags))? & 7 == 1 {
            let used = word(offset_of!(Item, used))?;
            out.push(Chunk { start, len, used });
        }
        Ok(true)
    })?;
    Ok(out)
}

/// The chunks that have a piece on this device.
fn chunks_on(dir: &File, devid: u64) -> Result<BTreeSet<u64>> {
    type Item = sys::btrfs_chunk;
    let mut out = BTreeSet::new();
    let kind = sys::BTRFS_CHUNK_ITEM_KEY;
    let (from, to) = ((0, kind, 0), (u64::MAX, kind, u64::MAX));
    let tree = sys::BTRFS_CHUNK_TREE_OBJECTID;
    walk(dir, tree, from, to, |(_, found, start), item| {
        if found == kind {
            let pieces = u16::from_le_bytes(take(item, offset_of!(Item, num_stripes))?);
            for n in 0..usize::from(pieces) {
                let at = offset_of!(Item, stripe) + n * size_of::<sys::btrfs_stripe>();
                if u64::from_le_bytes(take(item, at)?) == devid {
                    out.insert(start);
                }
            }
        }
        Ok(true)
    })?;
    Ok(out)
}

/// How many places refer to the pieces of files in a chunk. None if there are
/// more than `most`.
fn references(dir: &File, chunk: &Chunk, most: u64) -> Result<Option<u64>> {
    let mut refs = 0u64;
    let to = (chunk.start + chunk.len - 1, u32::MAX, u64::MAX);
    let tree = sys::BTRFS_EXTENT_TREE_OBJECTID;
    walk(dir, tree, (chunk.start, 0, 0), to, |(_, kind, _), item| {
        if kind == sys::BTRFS_EXTENT_ITEM_KEY {
            refs = refs.saturating_add(u64::from_le_bytes(take(item, 0)?));
        }
        Ok(refs <= most)
    })?;
    Ok((refs <= most).then_some(refs))
}

/// The room for records that moving a chunk takes while it goes on. Measured
/// with up to 30 snapshots, it was below half of this.
fn moving(refs: u64) -> u64 {
    32 * MIB + refs.saturating_mul(1 << 10)
}

/// The chunk that is cleared with the least work and surely fits. The files
/// in it move into the free space of the others, or to another device if this
/// one keeps the records from growing.
pub(super) fn clearable(path: &str, but: &BTreeSet<u64>, until: Instant) -> Result<Option<u64>> {
    let dir = File::open(path).map_err(unavailable)?;
    let (uuid, space) = Space::read(&dir)?;
    let room = space.room().saturating_sub(space.least());
    let mut chunks = data_chunks(&dir)?;
    let (tight, more) = match space.tightest() {
        Some((device, more)) => (chunks_on(&dir, device)?, more),
        None => Default::default(),
    };
    // No save can take the space while writing is stopped, and then even a
    // chunk that is nearly full is worth the work.
    let (spare, most_used) = if stopped(&uuid) {
        (128 * MIB, 100)
    } else {
        (512 * MIB, 90)
    };
    chunks.retain(|c| {
        let away = tight.contains(&c.start);
        let elsewhere = space.files.saturating_sub(c.len.saturating_sub(c.used));
        !but.contains(&c.start)
            && (away || c.used <= c.len / 100 * most_used)
            && elsewhere + if away { more } else { 0 } >= c.used + spare
    });
    // Only space on the tightest device lets the records grow.
    if chunks.iter().any(|c| tight.contains(&c.start)) {
        chunks.retain(|c| tight.contains(&c.start));
    }
    chunks.sort_unstable_by_key(|c| c.used);
    let most = (room.saturating_sub(moving(0)) >> 10).min(MOST_REFS);
    if room < moving(0) {
        return Ok(None);
    }
    let mut fitting = Vec::new();
    for c in chunks.iter().take(32) {
        if let Some(refs) = references(&dir, c, most)? {
            // Moving a reference takes about as long as copying this much.
            fitting.push((c.used + refs * (16 << 10), c.start));
        }
        if fitting.len() == 4 || Instant::now() >= until {
            break;
        }
    }
    Ok(fitting.into_iter().min().map(|(_, start)| start))
}

/// If the space held back is partly gone, how much files could take on other
/// devices than the one that is short of it.
pub(super) fn short(path: &str) -> Result<Option<u64>> {
    let (_, space) = Space::read(&File::open(path).map_err(unavailable)?)?;
    let short = space.room() < space.held() + space.stop_at();
    Ok(short.then(|| space.tightest().map_or(0, |(_, more)| more)))
}

/// Whether saves over the network may find no space for another chunk of files
/// beside one for records.
pub(super) fn narrow(path: &str) -> Result<bool> {
    let (_, space) = Space::read(&File::open(path).map_err(unavailable)?)?;
    Ok(space.growable() < 2 << 30)
}

/// Whether new snapshots should wait. Files that are shared with them need
/// more records when they change.
pub(super) fn crowded(path: &str) -> Result<bool> {
    let (_, space) = Space::read(&File::open(path).map_err(unavailable)?)?;
    Ok(space.room() < space.stop_at() + space.least())
}

/// Ask this before anything that makes Btrfs move files to other chunks, such
/// as removing a disk, changing the number of copies or shrinking. Gives the
/// room that is missing, 0 if there is enough. Without it the file system can
/// turn read-only in the middle. It says nothing about room for the files.
pub fn missing_to_move(path: &str) -> Result<u64> {
    let dir = File::open(path).map_err(unavailable)?;
    let (_, space) = Space::read(&dir)?;
    let room = space.room().saturating_sub(space.least());
    // More than a chunk of the smallest pieces with several snapshots takes.
    if room >= 2 << 30 {
        return Ok(0);
    }
    let mut missing = 0;
    for chunk in data_chunks(&dir)? {
        let most = 2 << 20;
        let needed = moving(references(&dir, &chunk, most)?.unwrap_or(most));
        missing = missing.max(needed.saturating_sub(room));
    }
    Ok(missing)
}

/// Refuses to start such a change, and says how much is missing.
pub fn require_room_to_move(path: &str) -> Result<()> {
    let missing = missing_to_move(path)?;
    if missing == 0 {
        return Ok(());
    }
    Err(crate::operation::Refusal(
        "smart-no-room-to-move",
        format!(
            "A folder is too full to move its files safely. About {} MB more has to be free first. Nothing was changed. Delete files or add a disk, then try again.",
            missing.div_ceil(1_000_000)
        ),
    ))
}

pub(super) const TOO_FULL: &str = "smart-no-room-to-move";

/// What a Parity file system on a device of this size leaves unused at the
/// end, so that a second tier can be added however full it is. Its records then
/// get a copy on each tier, so a whole chunk for them has to fit on the first
/// one too. In a smaller piece Btrfs turns read-only halfway.
fn tail(device: u64) -> u64 {
    let chunk = if device > 50 << 30 {
        1 << 30
    } else {
        256 * MIB
    };
    chunk.min(device / 10) + 64 * MIB
}

/// The size of a Parity file system on one device.
pub(super) fn without_tail(device: u64) -> u64 {
    device.saturating_sub(tail(device)) / MIB * MIB
}

/// The only device of a file system: its number, the size used and its own.
fn only_device(path: &str) -> Result<Option<(u64, u64, u64)>> {
    let dir = File::open(path).map_err(unavailable)?;
    let info = super::writers::recent::fs_info(&dir)?;
    let [dev] = &devices(&dir, info.max_id)?[..] else {
        return Ok(None);
    };
    let name = dev.path.split(|&c| c == 0).next().unwrap_or_default();
    let name = std::str::from_utf8(name).map_err(invalid)?;
    let whole = command("blockdev", &["--getsize64", name])?;
    Ok(Some((
        dev.devid,
        dev.total_bytes,
        whole.trim().parse().map_err(invalid)?,
    )))
}

/// Gives a Parity file system its whole device, but for the end that a second
/// tier needs. With `shrink`, it also gives up an end that it uses already.
pub(super) fn fill_device(path: &str, shrink: bool) -> Result<()> {
    let to = match only_device(path)? {
        Some((id, now, whole)) if now <= without_tail(whole) || shrink => {
            if now > without_tail(whole) {
                require_room_to_move(path)?;
            }
            format!("{id}:{}", without_tail(whole))
        }
        _ => "max".into(),
    };
    command("btrfs", &["filesystem", "resize", &to, path]).map(drop)
}

/// Lets the file system have the end of its device for a second tier.
pub(super) fn take_tail(path: &str) -> Result<()> {
    if let Some((id, ..)) = only_device(path)? {
        command(
            "btrfs",
            &["filesystem", "resize", &format!("{id}:max"), path],
        )?;
    }
    Ok(())
}

/// Refuses to add a second Parity tier of `new` bytes to a file system without
/// room for it, or if all of its records don't fit on the new tier as well.
pub fn require_room_for_tier(path: &str, new: u64) -> Result<()> {
    command("btrfs", &["filesystem", "sync", path])?;
    let dir = File::open(path).map_err(unavailable)?;
    let (uuid, space) = Space::read(&dir)?;
    let chunk = allocation(&uuid, "metadata/chunk_size")?;
    let ([left], Some((_, now, whole))) = (&space.unallocated[..], only_device(path)?) else {
        return Ok(());
    };
    let records = allocation(&uuid, "metadata/bytes_used")?;
    let needed = records + records / 8 + chunk + 64 * MIB;
    if new < needed {
        return Err(crate::operation::Refusal(
            TOO_FULL,
            format!(
                "The space on the new disks is too small for this folder. It needs at least {} GB there. Nothing was changed. Use larger disks.",
                needed.div_ceil(1_000_000_000)
            ),
        ));
    }
    let left = left + whole.saturating_sub(now);
    let missing = (chunk + 64 * MIB).saturating_sub(left);
    if missing == 0 {
        return Ok(());
    }
    Err(crate::operation::Refusal(
        TOO_FULL,
        format!(
            "This folder is too full to grow onto more disks. About {} MB more has to be free first. Nothing was changed. Delete files, then try again.",
            missing.div_ceil(1_000_000)
        ),
    ))
}

fn group(uuid: &str, key: &str) -> Option<u64> {
    let path = format!("/sys/fs/btrfs/{uuid}/qgroups/1_1/{key}");
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn limit_now(uuid: &str) -> Option<u64> {
    let set = group(uuid, "limit_flags")? & u64::from(sys::BTRFS_QGROUP_LIMIT_MAX_RFER) != 0;
    group(uuid, "max_referenced").filter(|_| set)
}

pub(super) fn stopped(uuid: &str) -> bool {
    limit_now(uuid) == Some(STOP)
}

/// How much more files may take before the kernel refuses them.
pub(super) fn left(uuid: &str) -> u64 {
    let Some(limit) = limit_now(uuid) else {
        return u64::MAX;
    };
    let taken = ["referenced", "rsv_data"].map(|k| group(uuid, k).unwrap_or(0));
    limit.saturating_sub(taken[0]).saturating_sub(taken[1])
}

/// The same, or None if the limit might not hold: one that can't be read, or
/// while space moves between chunks or devices.
pub(super) fn enforced(uuid: &str) -> Option<u64> {
    let doing = format!("/sys/fs/btrfs/{uuid}/exclusive_operation");
    if std::fs::read_to_string(doing).ok()?.trim() != "none" {
        return None;
    }
    let taken = group(uuid, "referenced")?.checked_add(group(uuid, "rsv_data")?)?;
    Some(limit_now(uuid)?.saturating_sub(taken))
}

/// The free space that files can really use.
pub(super) fn usable(path: &str, free: u64) -> u64 {
    let info = File::open(path)
        .ok()
        .and_then(|dir| super::writers::recent::fs_info(&dir).ok());
    info.map_or(free, |i| free.min(left(&name(&i.fsid))))
}

/// Since when nothing can be saved, by file system.
static FULL: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

fn note_full(uuid: &str) {
    let mut full = FULL.lock().unwrap_or_else(|e| e.into_inner());
    if left(uuid) >= 16 * MIB {
        full.remove(uuid);
    } else if !full.contains_key(uuid) {
        full.insert(uuid.into(), Instant::now());
    }
}

/// Whether nothing more can be saved, for want of space for files or records.
/// Writing can also stop for a moment under load, which nobody has to know.
pub(super) fn full(uuid: &str) -> bool {
    let full = FULL.lock().unwrap_or_else(|e| e.into_inner());
    full.get(uuid)
        .is_some_and(|since| since.elapsed() > Duration::from_secs(10))
}

fn set_limit(dir: &File, limit: u64) -> Result<()> {
    let mut args = zeroed::<sys::btrfs_ioctl_qgroup_limit_args>();
    args.qgroupid = GROUP;
    args.lim.flags = sys::BTRFS_QGROUP_LIMIT_MAX_RFER.into();
    args.lim.max_rfer = limit;
    control(dir, ioctl::BTRFS_IOC_QGROUP_LIMIT, &mut args).map_err(unavailable)
}

/// Turns the quota on if needed and puts folders and snapshots under it. The
/// root, number 5, stays out: deleting a snapshot in it would need free quota.
fn enroll(dir: &File, uuid: &str) -> Result<()> {
    let base = format!("/sys/fs/btrfs/{uuid}/qgroups");
    match std::fs::read_to_string(format!("{base}/mode")) {
        Ok(mode) if mode.trim() == "squota" => {}
        Ok(mode) => return Err(invalid(format!("unexpected quota mode {}", mode.trim()))),
        Err(_) => {
            let mut args = zeroed::<sys::btrfs_ioctl_quota_ctl_args>();
            args.cmd = sys::BTRFS_QUOTA_CTL_ENABLE_SIMPLE_QUOTA.into();
            control(dir, ioctl::BTRFS_IOC_QUOTA_CTL, &mut args).map_err(unavailable)?;
        }
    }
    if group(uuid, "referenced").is_none() {
        let mut args = zeroed::<sys::btrfs_ioctl_qgroup_create_args>();
        (args.create, args.qgroupid) = (1, GROUP);
        control(dir, ioctl::BTRFS_IOC_QGROUP_CREATE, &mut args).map_err(unavailable)?;
    }
    let (mut all, mut inside) = (Vec::new(), BTreeSet::new());
    let (from, to) = ((0, 0, 0), (u64::MAX, u32::MAX, u64::MAX));
    let tree = sys::BTRFS_QUOTA_TREE_OBJECTID;
    walk(dir, tree, from, to, |(object, kind, offset), _| {
        if kind == sys::BTRFS_QGROUP_INFO_KEY && (256..1 << 48).contains(&offset) {
            all.push(offset);
        }
        if kind == sys::BTRFS_QGROUP_RELATION_KEY && offset == GROUP {
            inside.insert(object);
        }
        Ok(true)
    })?;
    for src in all.into_iter().filter(|id| !inside.contains(id)) {
        let mut args = zeroed::<sys::btrfs_ioctl_qgroup_assign_args>();
        (args.assign, args.src, args.dst) = (1, src, GROUP);
        match control(dir, ioctl::BTRFS_IOC_QGROUP_ASSIGN, &mut args) {
            // Deleted meanwhile, or already inside.
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::ENOENT | libc::EINVAL | libc::EEXIST)
                ) => {}
            done => done.map_err(unavailable)?,
        }
    }
    Ok(())
}

/// Sets the limit that fits the space there is now. True if little is left for
/// files or records.
pub(super) fn renew(path: &str) -> Result<bool> {
    let dir = File::open(path).map_err(unavailable)?;
    let _one = LIMIT.lock().unwrap_or_else(|e| e.into_inner());
    let (uuid, space) = Space::read(&dir)?;
    enroll(&dir, &uuid)?;
    let (Some(used), now) = (group(&uuid, "referenced"), limit_now(&uuid)) else {
        return Err(invalid("quota not readable"));
    };
    let near = space.room() < space.held() + space.stop_at() || space.allowance() < 8 << 30;
    let Some(next) = space.limit(used, now) else {
        return Ok(near);
    };
    set_limit(&dir, next)?;
    if next == STOP {
        tracing::warn!(
            path,
            room = space.room(),
            "writing stopped until there is room"
        );
        // Room that was given up counts once this change is on the disks.
        let mut transaction = 0u64;
        control(&dir, ioctl::BTRFS_IOC_START_SYNC, &mut transaction).map_err(unavailable)?;
    } else if now == Some(STOP) {
        tracing::info!(path, "writing goes on");
    }
    Ok(near)
}

/// Nobody watches after this. Whatever is written takes less for records than
/// it counts for, so the room for them also bounds what may still be written.
pub fn leave_safe() {
    for home in homes() {
        let tighten = || -> Result<()> {
            let dir = File::open(&home.path).map_err(unavailable)?;
            let (uuid, space) = Space::read(&dir)?;
            let (Some(used), Some(now)) = (group(&uuid, "referenced"), limit_now(&uuid)) else {
                return Ok(());
            };
            let safe = used + space.room().saturating_sub(space.stop_at());
            if safe < now {
                set_limit(&dir, safe)?;
            }
            Ok(())
        };
        if let Err(e) = tighten() {
            tracing::warn!(path = home.path, %e, "limit for files not tightened");
        }
    }
}

struct Home {
    pool: String,
    path: String,
}

/// The mounted file systems of all pools that can be written to.
fn homes() -> Vec<Home> {
    let mounts = std::fs::read_to_string("/proc/thread-self/mountinfo").unwrap_or_default();
    mounts.lines().filter_map(home).collect()
}

fn home(line: &str) -> Option<Home> {
    let (mount, fs) = line.split_once(" - ")?;
    let path = mount.split(' ').nth(4)?;
    let (pool, name) = path
        .strip_prefix("/run/enzimos-server/pools/")?
        .split_once('/')?;
    let whole = mount.split(' ').nth(3) == Some("/") && !name.contains('/');
    let writable = |options: &str| options.split(',').any(|o| o == "rw");
    let kind = ["a", "p", "fm-"].iter().any(|k| name.starts_with(k));
    (whole
        && kind
        && fs.starts_with("btrfs ")
        && writable(mount.split(' ').nth(5)?)
        && writable(fs.rsplit(' ').next()?))
    .then(|| Home {
        pool: pool.into(),
        path: path.into(),
    })
}

#[derive(Default)]
struct Seen {
    uuid: String,
    counters: Vec<u64>,
    failed: bool,
    near: bool,
}

/// Clearing waits for this, as it would get in the way of mounting the pools.
static STARTED: AtomicBool = AtomicBool::new(false);

pub fn start_clearing() {
    STARTED.store(true, Ordering::SeqCst);
}

/// Never returns. Looks only at counters in memory, so disks can sleep.
pub fn watch(mount: &IntentMount) {
    static CLEARING: AtomicBool = AtomicBool::new(false);
    let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
    let mut cleared = Instant::now();
    loop {
        let homes = homes();
        seen.retain(|path, _| homes.iter().any(|h| &h.path == path));
        let mut near = false;
        let mut wanted = BTreeSet::new();
        let mut open = BTreeSet::new();
        for home in &homes {
            let last = seen.entry(home.path.clone()).or_default();
            match look(&home.path, last) {
                Ok(close) => {
                    near |= close;
                    last.failed = false;
                }
                Err(e) => {
                    if !last.failed {
                        tracing::warn!(path = home.path, %e, "space for records not kept free");
                    }
                    last.failed = true;
                }
            }
            note_full(&last.uuid);
            open.insert(last.uuid.clone());
            if !last.uuid.is_empty() && super::compact::worth_it(&home.path, &last.uuid) {
                wanted.insert(home.pool.clone());
            }
        }
        // One that was closed is not full but closed.
        let mut full = FULL.lock().unwrap_or_else(|e| e.into_inner());
        full.retain(|uuid, _| open.contains(uuid));
        drop(full);
        if !wanted.is_empty()
            && STARTED.load(Ordering::SeqCst)
            && cleared.elapsed() > Duration::from_secs(5)
            && !CLEARING.swap(true, Ordering::SeqCst)
        {
            cleared = Instant::now();
            let mount = mount.clone();
            std::thread::spawn(move || {
                for pool in wanted {
                    if let Err(e) = super::compact::maintain(&mount, &pool) {
                        tracing::warn!(pool, %e, "deleted files still take up room");
                    }
                }
                CLEARING.store(false, Ordering::SeqCst);
            });
        }
        std::thread::sleep(Duration::from_millis(if near { 200 } else { 1000 }));
    }
}

/// Renews the limit if anything changed. True if it is close.
fn look(path: &str, last: &mut Seen) -> Result<bool> {
    if last.uuid.is_empty() {
        let dir = File::open(path).map_err(unavailable)?;
        let info = super::writers::recent::fs_info(&dir)?;
        last.uuid = name(&info.fsid);
    }
    // The size changes when the folder grows, even if nothing is written.
    let size = nix::sys::statvfs::statvfs(path).map_err(unavailable)?;
    let mut counters = vec![size.blocks()];
    for kind in ["data", "metadata"] {
        for key in [
            "total_bytes",
            "bytes_used",
            "bytes_pinned",
            "bytes_reserved",
        ] {
            counters.push(allocation(&last.uuid, &format!("{kind}/{key}"))?);
        }
    }
    if counters == last.counters && !last.failed {
        return Ok(last.near);
    }
    last.counters = counters;
    last.near = renew(path)?;
    Ok(last.near)
}

#[test]
fn files_leave_room_for_records_and_stop_when_it_runs_out() {
    let gib = 1u64 << 30;
    let mirror = |unallocated: u64, files: u64, records: u64| Space {
        ids: vec![1, 2],
        size: vec![48 * gib; 2],
        unallocated: vec![unallocated; 2],
        data_copies: 2,
        record_copies: 2,
        data_chunk: gib,
        files,
        records,
        reserve: 60 * MIB,
    };
    // Plenty of space, less than one more chunk, and none.
    assert_eq!(mirror(20 * gib, 0, 250 * MIB).allowance(), 19 * gib);
    assert_eq!(mirror(gib, 5 * gib, 250 * MIB).allowance(), 5 * gib);
    let full = mirror(0, 5 * gib, 250 * MIB);
    assert_eq!(full.limit(40 * gib, None), Some(45 * gib));
    assert_eq!(full.limit(40 * gib, Some(45 * gib)), None);
    let crowded = mirror(0, 5 * gib, 90 * MIB);
    assert_eq!(crowded.limit(40 * gib, Some(45 * gib)), Some(STOP));
    assert_eq!(
        mirror(0, 5 * gib, 150 * MIB).limit(40 * gib, Some(STOP)),
        None
    );
    assert_eq!(full.limit(40 * gib, Some(STOP)), Some(45 * gib));
    // A second Parity tier: files may fill it, although the first is full.
    let grown = Space {
        size: vec![24 * gib, 100 * gib],
        unallocated: vec![gib / 2, 100 * gib],
        data_copies: 1,
        ..mirror(0, 0, 250 * MIB)
    };
    assert_eq!(grown.allowance(), 99 * gib);
    // Files leave the first one, as records need space on both.
    assert_eq!(grown.tightest(), Some((1, 100 * gib)));
    assert_eq!(full.tightest(), None);
    // A second tier always finds a whole chunk for records on the first.
    assert_eq!(24 * gib - without_tail(24 * gib), 320 * MIB);
    assert_eq!(60 * gib - without_tail(60 * gib), 1088 * MIB);
    // Two copies on one disk, and on disks of different sizes.
    assert_eq!(fitting(&[gib], 2), gib / 2);
    assert_eq!(fitting(&[gib, 5 * gib], 2), gib);
    assert_eq!(fitting(&[gib, gib, 9 * gib], 3), gib);
}
