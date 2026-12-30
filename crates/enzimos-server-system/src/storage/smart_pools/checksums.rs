//! The checksum layer (dm-integrity) of a volume. Every place that opens one
//! for use goes through here, because the options have to be the same.
//!
//! A volume of a set with `Marks` writes data once. It marks an area before
//! the first write there, and after a power cut the kernel computes the
//! checksums of the marked areas again. A sector in them that can't be read
//! makes the kernel refuse the whole volume, so md only starts once they were
//! read or enough time passed, and such sectors are replaced before that.
mod marked;

use super::linux::{command, lvm_on, mutate_pv};
use super::records::{Member, ParitySet, ParitySetState};
use super::ssd_tier::{self, FastMirrorRecord};
use super::writers::cohort::stopping;
use super::{IntentMount, Result, Store, invalid, require, unavailable};
use enzimos_server_protocol::SmartOperation;
pub(super) use marked::{DOUBTFUL, FailedSide, Notes, crc32c, read_direct, read_marked};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Older servers must not open a pool that carries this.
const MIN_READER: u32 = 5;

/// 64 MiB, as much as the disk has between two groups of checksums.
const AREA_SECTORS: u64 = 1 << 17;

/// How long the reading may keep a folder closed. The rest is read behind md.
const PATIENCE: Duration = Duration::from_secs(60);

/// A disk with more unreadable blocks than this in one area is broken.
const FEW: usize = 64;

/// Tag of a volume with a block that was unreadable and is not wrong yet.
const LOST: &str = "enz_lost_";

/// Tag of a volume with a block that is wrong now, until md has rebuilt it.
const SPOILED: &str = "enz_spoiled_";
const WRONG: u8 = 0xa5;

/// Never the same twice. After another power cut the checksum of the last one
/// can be right, and that one must not come back.
fn wrong() -> Result<[u8; 4096]> {
    let mut block = [WRONG; 4096];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    block[..16].copy_from_slice(&now.map_err(invalid)?.as_nanos().to_le_bytes());
    Ok(block)
}

/// How the volumes of a set remember what a power cut can have left without
/// right checksums.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Marks {
    min_reader: u32,
    area_sectors: u64,
}

impl Marks {
    pub(super) fn valid(&self) -> bool {
        self.min_reader == MIN_READER
            && self.area_sectors.is_power_of_two()
            && (1 << 13..=1 << 21).contains(&self.area_sectors)
    }
}

/// What a set gets that is made or closed now. An update that may still be
/// taken back leaves the pools readable for the version before it.
pub(super) fn chosen() -> Option<Marks> {
    crate::update::automation_ready().then_some(Marks {
        min_reader: MIN_READER,
        area_sectors: AREA_SECTORS,
    })
}

/// Opens a volume that no set owns, or one with a journal.
pub(super) fn open(volume: &str, name: &str) -> Result<()> {
    open_marked(volume, name, None)
}

/// A volume that was cut off keeps the size of its own marks. With another one
/// the kernel would read the whole disk.
pub(super) fn open_marked(volume: &str, name: &str, marks: Option<&Marks>) -> Result<()> {
    let own = Header::read(volume)?.and_then(|h| h.marked());
    if own.is_some() {
        opened().insert(name.into(), Instant::now());
    }
    let Some(area) = own.or(marks.map(|m| m.area_sectors)) else {
        return open_with(volume, name, &[]);
    };
    open_with(
        volume,
        name,
        &[
            "--integrity-bitmap-mode",
            "--bitmap-sectors-per-bit",
            &area.to_string(),
            "--bitmap-flush-time",
            "10000",
        ],
    )
}

/// Lets the kernel give a volume whose marks were read a new journal.
pub(super) fn end_marks(volume: &str, name: &str) -> Result<()> {
    if !cut_off(volume)? {
        return Ok(());
    }
    open_marked(volume, name, None)?;
    let end = Instant::now() + PATIENCE;
    while unfinished(name) {
        if stopping() || Instant::now() > end {
            close_unfinished(name)?;
            return Err(unavailable("the checksums were not finished"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    command("integritysetup", &["close", name]).map(drop)
}

pub(super) fn open_with(volume: &str, name: &str, options: &[&str]) -> Result<()> {
    let mut args = vec!["open", "--buffer-sectors", "128"];
    args.extend(options);
    args.extend([volume, name]);
    command("integritysetup", &args).map(drop)
}

/// Writes over the start of a closed volume, also where it can't be read.
pub(super) fn erase_header(volume: &str) -> Result<()> {
    let file = direct(volume, true).map_err(unavailable)?;
    super::parity::write_zeros(&file, 0, 1 << 20)?;
    file.sync_all().map_err(unavailable)
}

/// Whether a volume that isn't open was cut off while it had marks.
pub(super) fn cut_off(volume: &str) -> Result<bool> {
    Ok(Header::read(volume)?.is_some_and(|h| h.marked().is_some()))
}

/// The first part of the data of a closed volume that was cut off, as a table
/// for dmsetup.
pub(super) fn start_of_marked(volume: &str) -> Result<Option<String>> {
    let Some(header) = Header::read(volume)?.filter(|h| h.marked().is_some()) else {
        return Ok(None);
    };
    let (_, data, _) = header.part(0)?;
    let sectors = header.interleave_sectors.min(header.provided);
    Ok(Some(format!("0 {sectors} linear {volume} {}", data * 8)))
}

/// When volumes were opened whose marked areas had to be read again.
fn opened() -> MutexGuard<'static, BTreeMap<String, Instant>> {
    static OPENED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
    OPENED.lock().unwrap_or_else(|e| e.into_inner())
}

#[repr(align(4096))]
struct Block<const N: usize>([u8; N]);

fn direct(path: &str, write: bool) -> std::io::Result<File> {
    File::options()
        .read(true)
        .write(write)
        .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT)
        .open(path)
}

/// Reads the first block from the disk itself, never from memory.
pub(super) fn read_block(volume: &Path) -> std::io::Result<()> {
    let mut block = Block([0; 4096]);
    direct(&volume.to_string_lossy(), false)?.read_exact_at(&mut block.0, 0)
}

/// Only an I/O error from the read itself identifies an unreadable header.
/// An open can fail simply because the volume is in use.
pub(super) fn header_error(volume: &str, stripe_member: bool) -> Result<bool> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECT | if stripe_member { 0 } else { libc::O_EXCL })
        .open(volume)
        .map_err(unavailable)?;
    let mut block = Block([0; 4096]);
    let read = |buf: &mut [u8], at| match file.read_exact_at(buf, at) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(true),
        Err(e) => Err(unavailable(e)),
    };
    if stripe_member {
        // md 1.2 superblock and the first block after the stripe's data offset.
        return Ok(read(&mut block.0, 4096)? || read(&mut block.0, 4096 * 1024)?);
    }
    if read(&mut block.0, 0)? {
        return Ok(true);
    }
    let h = Header::parse(&block.0).ok_or_else(|| invalid("no checksums"))?;
    if let Some(area) = h.marked() {
        for n in 1..=h.provided.div_ceil(area).div_ceil(4096 * 8) {
            if read(&mut block.0, n * 4096)? {
                return Ok(true);
            }
        }
    }
    // The md superblock is in the second block of data.
    read(&mut block.0, (h.part(0)?.1 + 1) * 4096)
}

/// What the kernel keeps in the first sector of a volume.
#[derive(Debug, PartialEq, Eq)]
struct Header {
    interleave_sectors: u64,
    tag_size: u16,
    journal_sections: u64,
    provided: u64,
    flags: u32,
    block_sectors: u64,
    area_sectors: u64,
    position: u64,
    /// Goes into every checksum before the data.
    salt: Option<[u8; 16]>,
}

const RECALCULATING: u32 = 2;
const DIRTY_BITMAP: u32 = 4;
const SALTED: u32 = 16;

impl Header {
    /// Nothing for a volume that has none or that isn't there.
    fn read(volume: &str) -> Result<Option<Self>> {
        let file = match direct(volume, false) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            file => file.map_err(unavailable)?,
        };
        let mut block = Block([0; 4096]);
        file.read_exact_at(&mut block.0, 0).map_err(unavailable)?;
        Ok(Self::parse(&block.0))
    }

    fn parse(raw: &[u8]) -> Option<Self> {
        let number = |at: usize, bytes: usize| {
            raw[at..at + bytes]
                .iter()
                .rev()
                .fold(0u64, |n, b| n << 8 | u64::from(*b))
        };
        let power = |at: usize| 1u64.checked_shl(raw[at].into());
        (raw.starts_with(b"integrt\0")).then_some(())?;
        let block_sectors = power(28)?;
        Some(Self {
            interleave_sectors: power(9)?,
            tag_size: number(10, 2) as u16,
            journal_sections: number(12, 4),
            provided: number(16, 8),
            flags: number(24, 4) as u32,
            block_sectors,
            area_sectors: block_sectors.checked_mul(power(29)?)?,
            position: number(32, 8),
            salt: (raw[24] & SALTED as u8 != 0).then(|| std::array::from_fn(|i| raw[48 + i])),
        })
    }

    fn marked(&self) -> Option<u64> {
        (self.flags & DIRTY_BITMAP != 0).then_some(self.area_sectors)
    }

    /// Whether the volume was closed with right checksums everywhere.
    fn settled(&self) -> bool {
        self.flags & DIRTY_BITMAP == 0
            && (self.flags & RECALCULATING == 0 || self.position >= self.provided)
    }

    /// The 4 KiB blocks of the part that `sector` is in: where its checksums
    /// start, where its data starts, and the end.
    fn part(&self, sector: u64) -> Result<(u64, u64, u64)> {
        require(
            self.tag_size == 4 && self.block_sectors == 8 && self.interleave_sectors >= 1 << 13,
            "unknown layout of the checksums",
        )?;
        let checksums = (self.interleave_sectors / 1024).next_multiple_of(8);
        let start = 8
            + self.journal_sections * 392
            + sector / self.interleave_sectors * (self.interleave_sectors + checksums);
        let end = start + checksums + self.interleave_sectors;
        Ok((start / 8, (start + checksums) / 8, end / 8))
    }

    /// The sector that a 4 KiB block of data holds.
    fn sector(&self, block: u64) -> Result<u64> {
        let (_, data, end) = self.part(0)?;
        let past = (block.checked_sub(data)).ok_or_else(|| invalid("invalid block"))?;
        let part = past / (end - self.part(0)?.0);
        let sector = part * self.interleave_sectors;
        Ok(sector + (block - self.part(sector)?.1) * 8)
    }
}

/// An open volume of a set.
pub(super) struct Volume {
    pub disk: Member,
    pub path: String,
    pub name: String,
    pub marks: Option<Marks>,
}

enum Reading {
    Done,
    At,
    /// The kernel gave the volume up at this sector.
    Stopped(u64),
}

/// How far the kernel is with the marked areas of an open volume.
fn reading(name: &str) -> Result<Reading> {
    let Some(at) = position(&command("dmsetup", &["status", name])?)? else {
        return Ok(Reading::Done);
    };
    // The header of the array is there. A wrong checksum is another error.
    let refused = direct(&format!("/dev/mapper/{name}"), false)
        .and_then(|f| f.read_exact_at(&mut Block([0; 4096]).0, 4096))
        .is_err_and(|e| e.raw_os_error() == Some(libc::EIO));
    Ok(if refused {
        Reading::Stopped(at)
    } else {
        Reading::At
    })
}

fn position(status: &str) -> Result<Option<u64>> {
    let fields: Vec<&str> = status.split_whitespace().collect();
    let [_, _, "integrity", _, provided, at, ..] = fields[..] else {
        return Err(invalid("unexpected state of the checksums"));
    };
    if at == "-" || at == provided {
        return Ok(None);
    }
    at.parse().map(Some).map_err(invalid)
}

/// Whether closing this volume now would lose which areas are still to be read.
pub(super) fn unfinished(name: &str) -> bool {
    command("dmsetup", &["status", name]).is_ok_and(|s| matches!(position(&s), Ok(Some(_))))
        && command("dmsetup", &["table", name]).is_ok_and(|t| t.contains(" sectors_per_bit:"))
}

impl Volume {
    /// The blocks that are recorded with this tag.
    fn tagged(&self, tag: &str) -> Result<Vec<u64>> {
        let tags = lvm_on(
            &self.disk,
            "lvs",
            &["--noheadings", "-o", "lv_tags", &self.path],
        )?;
        Ok(tags
            .trim()
            .split(',')
            .filter_map(|t| t.strip_prefix(tag)?.parse().ok())
            .collect())
    }

    /// Replaces the first tag of these blocks with the second in one step.
    fn retag(&self, blocks: &[u64], old: Option<&str>, new: Option<&str>) -> Result<()> {
        let change = |how: &'static str, tag: Option<&str>| -> Vec<String> {
            (blocks.iter().filter_map(|b| Some(format!("{}{b}", tag?))))
                .flat_map(|t| [how.to_owned(), t])
                .collect()
        };
        let tags = [change("--deltag", old), change("--addtag", new)].concat();
        if tags.is_empty() {
            return Ok(());
        }
        let mut args: Vec<&str> = tags.iter().map(String::as_str).collect();
        args.push(&self.path);
        mutate_pv(&self.disk, "lvchange", &args)
    }

    /// The sectors that md has to read to rebuild what was unreadable. Nothing
    /// if there was no such block.
    pub(super) fn spoiled(&self) -> Result<Option<Vec<u64>>> {
        let blocks = self.tagged(SPOILED)?;
        if blocks.is_empty() {
            return Ok(None);
        }
        let header = Header::read(&self.path)?.ok_or_else(|| invalid("no checksums"))?;
        let left = self.still_wrong(blocks)?;
        left.iter()
            .map(|b| header.sector(*b))
            .collect::<Result<_>>()
            .map(Some)
    }

    fn still_wrong(&self, mut blocks: Vec<u64>) -> Result<Vec<u64>> {
        let file = direct(&self.path, false).map_err(unavailable)?;
        let mut now = Block([0; 4096]);
        let mut failed = None;
        blocks.retain(|b| {
            let read = file.read_exact_at(&mut now.0, b * 4096);
            let wrong = read.is_ok() && now.0[16..].iter().all(|b| *b == WRONG);
            failed = failed.take().or(read.err());
            wrong
        });
        failed.map_or(Ok(blocks), |e| Err(unavailable(e)))
    }

    /// Forgets the blocks that md has written again.
    pub(super) fn forget_rebuilt(&self) -> Result<()> {
        let mut blocks = self.tagged(SPOILED)?;
        let left = self.still_wrong(blocks.clone())?;
        blocks.retain(|b| !left.contains(b));
        self.retag(&blocks, Some(SPOILED), None)
    }

    fn write(&self, blocks: &[u64], contents: &[u8; 4096]) -> Result<()> {
        let file = direct(&self.path, true).map_err(unavailable)?;
        for block in blocks {
            file.write_all_at(&Block(*contents).0, block * 4096)
                .map_err(unavailable)?;
        }
        file.sync_all().map_err(unavailable)
    }

    /// Lets the kernel go on behind blocks that can't be read. Until `spoil`
    /// they would count as right, so they are recorded before they change.
    fn replace_unreadable(&self, at: u64) -> Result<()> {
        close_unfinished(&self.name)?;
        let replaced = (|| {
            let header = Header::read(&self.path)?.ok_or_else(|| invalid("no checksums"))?;
            let (start, data, end) = header.part(at)?;
            let bad = unreadable(&self.path, start, end)?;
            require(
                !bad.is_empty() && bad.len() <= FEW,
                &format!("{} unreadable blocks", bad.len()),
            )?;
            let lost: Vec<u64> = bad.iter().copied().filter(|b| *b >= data).collect();
            self.retag(&lost, None, Some(LOST))?;
            super::pause("checksum-lost-recorded");
            self.write(&bad, &[0; 4096])?;
            super::pause("checksum-lost-replaced");
            tracing::warn!(
                volume = self.name,
                blocks = bad.len(),
                "unreadable blocks replaced"
            );
            Ok(())
        })();
        self.open()?;
        replaced
    }

    fn open(&self) -> Result<()> {
        let since = opened().get(&self.name).copied();
        open_marked(&self.path, &self.name, self.marks.as_ref())?;
        if let Some(since) = since {
            opened().insert(self.name.clone(), since);
        }
        Ok(())
    }

    /// Makes the checksums of replaced blocks wrong, so that md repairs them
    /// from the other disks and nobody ever reads the zeros. `again` are those
    /// that md had not rebuilt before the power failed.
    fn spoil(&self, lost: &[u64], again: &[u64]) -> Result<()> {
        command("integritysetup", &["close", &self.name])?;
        let spoiled = (|| {
            require(
                Header::read(&self.path)?.is_some_and(|h| h.settled()),
                "the checksums were not finished",
            )?;
            self.write(&[lost, again].concat(), &wrong()?)?;
            super::pause("checksum-lost-spoiled");
            self.retag(lost, Some(LOST), Some(SPOILED))
        })();
        self.open()?;
        spoiled
    }
}

fn unreadable(path: &str, start: u64, end: u64) -> Result<Vec<u64>> {
    const MANY: u64 = 256;
    let file = direct(path, false).map_err(unavailable)?;
    let mut found = Vec::new();
    let mut many = Box::new(Block([0; MANY as usize * 4096]));
    let mut at = start;
    while at < end && found.len() <= FEW {
        let next = (at + MANY).min(end);
        let part = &mut many.0[..(next - at) as usize * 4096];
        found.extend(read_blocks(&file, at, part, false)?);
        at = next;
    }
    Ok(found)
}

/// Reads these blocks and returns those that can't be read. With `whole`, one
/// of them stands for all.
fn read_blocks(file: &File, at: u64, into: &mut [u8], whole: bool) -> Result<Vec<u64>> {
    let refused = |read: std::io::Result<()>| match read {
        Err(e)
            if [libc::EIO, libc::ENODATA, libc::EREMOTEIO]
                .map(Some)
                .contains(&e.raw_os_error()) =>
        {
            Ok(true)
        }
        read => read.map(|()| false).map_err(unavailable),
    };
    let mut found = Vec::new();
    if refused(file.read_exact_at(into, at * 4096))? {
        for (block, part) in (at..).zip(into.chunks_mut(4096)) {
            if whole || refused(file.read_exact_at(part, block * 4096))? {
                found.push(block);
            }
        }
    }
    Ok(found)
}

/// Closes a volume like a power cut does. A normal close gives up its marks,
/// and the next start would have to read the rest of the disk.
pub(super) fn close_unfinished(name: &str) -> Result<()> {
    if let Ok(volume) = File::open(format!("/dev/mapper/{name}")) {
        // A volume that the kernel gave up refuses this.
        let _ = volume.sync_all();
    }
    let below = command("dmsetup", &["deps", "-o", "devname", name])?;
    let below = (below.split_once('('))
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(dev, _)| dev.to_owned())
        .filter(|_| below.matches('(').count() == 1)
        .ok_or_else(|| invalid("unexpected volume below the checksums"))?;
    let table = command("dmsetup", &["table", &below])?;
    command("dmsetup", &["wipe_table", "--noflush", &below])?;
    let closed = command("integritysetup", &["close", name]);
    command("dmsetup", &["reload", &below, "--table", table.trim()])?;
    command("dmsetup", &["resume", &below])?;
    closed.map(drop)
}

/// Volumes that can't be read even without their bad blocks, or that have too
/// many. Their set goes on as if the disk were gone.
fn broken() -> MutexGuard<'static, BTreeSet<String>> {
    static BROKEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    BROKEN.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn is_broken(name: &str) -> bool {
    broken().contains(name)
}

/// The arrays that use this volume.
fn arrays(name: &str) -> Result<Vec<PathBuf>> {
    let dev = std::fs::canonicalize(format!("/dev/mapper/{name}")).map_err(unavailable)?;
    let dev = dev.file_name().ok_or_else(|| invalid("invalid volume"))?;
    std::fs::read_dir(Path::new("/sys/block").join(dev).join("holders"))
        .map_err(unavailable)?
        .map(|a| Ok(Path::new("/dev").join(a.map_err(unavailable)?.file_name())))
        .collect()
}

/// One step for one volume. Returns whether md still has to wait for it.
fn advance(v: &Volume, lost: &mut Option<Vec<u64>>) -> Result<bool> {
    static REPLACING: Mutex<()> = Mutex::new(());
    let now = reading(&v.name)?;
    if let Reading::At = now {
        if lost.is_none() {
            *lost = Some([v.tagged(LOST)?, v.tagged(SPOILED)?].concat());
        }
        let since = *opened().entry(v.name.clone()).or_insert_with(Instant::now);
        let kept = lost.as_ref().is_some_and(|l| !l.is_empty());
        return Ok(kept || since.elapsed() < PATIENCE);
    }
    if let Reading::Done = now
        && lost.as_ref().is_some_and(Vec::is_empty)
    {
        return Ok(false);
    }
    // Two may wait for the same volume.
    let _one = REPLACING.lock().unwrap_or_else(|e| e.into_inner());
    match reading(&v.name)? {
        Reading::At => return Ok(true),
        Reading::Stopped(at) => {
            *lost = None;
            v.replace_unreadable(at)?;
            return Ok(true);
        }
        Reading::Done => {}
    }
    let blocks = v.tagged(LOST)?;
    // Their checksums can be right again if the power failed before md was
    // done. Once md runs, this has been seen to.
    let again = if arrays(&v.name)?.is_empty() {
        v.still_wrong(v.tagged(SPOILED)?)?
    } else {
        Vec::new()
    };
    if !blocks.is_empty() || !again.is_empty() {
        v.spoil(&blocks, &again)?;
    }
    // Those that only a full check has rebuilt.
    v.forget_rebuilt()?;
    *lost = Some(Vec::new());
    Ok(false)
}

/// md must not start before this. Marked areas are read until `PATIENCE` is
/// over, but nothing starts on replaced blocks or on a volume that stopped.
pub(super) fn settle(volumes: &[Volume]) -> Result<()> {
    let mut states = vec![(None, 0); volumes.len()];
    loop {
        let mut wait = false;
        for (v, (lost, failures)) in volumes.iter().zip(&mut states) {
            if is_broken(&v.name) {
                continue;
            }
            match advance(v, lost) {
                Ok(waits) => wait |= waits,
                Err(e) if *failures < 3 => {
                    tracing::warn!(volume = v.name, %e, "the disk is read again");
                    *failures += 1;
                    wait = true;
                }
                Err(e) => {
                    tracing::error!(volume = v.name, %e, "the disk is left out");
                    broken().insert(v.name.clone());
                    super::guard::verified_dm_close(&v.name, None, Some(&v.path))?;
                }
            }
        }
        if !wait {
            return Ok(());
        }
        require(!stopping(), "the server is stopping")?;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The marks of a mirror whose two sides are both in use and equal.
pub(super) fn mirror_marks(fm: &FastMirrorRecord) -> Option<&Marks> {
    (fm.marks.as_ref()).filter(|_| fm.saves_on.is_none() && fm.first_pass.is_none())
}

pub(super) fn can_mark_mirror(fm: &FastMirrorRecord) -> bool {
    fm.marks.is_none() && fm.saves_on.is_none() && fm.first_pass.is_none()
}

pub(super) fn can_mark(set: &ParitySet) -> bool {
    set.marks.is_none()
        && set.state == ParitySetState::Ready
        && set.absent().is_empty()
        && (set.members.iter()).all(|m| m.sector_size == 4096 && m.tag_size == 4)
}

/// Gives the sets and mirrors of a pool marks before anything of it is opened.
pub(super) fn mark_sets(s: &mut Store, pool: &str) -> Result<()> {
    let Some(marks) = chosen() else { return Ok(()) };
    if !s.enrolled_pools()?.iter().any(|p| p == pool) || s.history(pool)?.tip().is_none() {
        return Ok(());
    }
    let layout = s.verified_layout(pool)?;
    let homes: Vec<String> = (layout.parity_sets.iter())
        .filter(|set| can_mark(set))
        .map(|set| set.home_id.clone())
        .chain(
            (layout.fast_mirrors.iter())
                .filter(|fm| can_mark_mirror(fm))
                .map(|fm| fm.home_id.clone()),
        )
        .collect();
    for home in homes {
        let Some(mut next) = super::ready::idle(s, pool)? else {
            continue;
        };
        if !next.local.missing.is_empty() || super::activation::degraded(&next) {
            continue;
        }
        if let Some(set) = next.parity_sets.iter_mut().find(|p| p.home_id == home) {
            if !set.absent().is_empty() || super::parity::opened(pool, set)? {
                continue;
            }
            set.marks = Some(marks.clone());
        }
        if let Some(fm) = next.fast_mirrors.iter_mut().find(|f| f.home_id == home) {
            if !ssd_tier::both_sides_equal(pool, fm, &s.journal)? {
                continue;
            }
            fm.marks = Some(marks.clone());
        }
        let base = s.history(pool)?.tip().cloned();
        let base = base.ok_or_else(|| invalid("missing pool head"))?;
        let disks = (next.members.iter().cloned())
            .map(super::media::RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let digest = super::records::digest(format!("marks:{home}:{marks:?}").as_bytes());
        s.commit(
            pool,
            Some(&base),
            SmartOperation::SmartPoolGrow,
            &digest,
            &next,
            &disks,
        )?;
        drop(disks);
        s.advance_live(&base)?;
        tracing::info!(pool, home, "files are written once from now on");
    }
    Ok(())
}

/// Homes, by pool, that open once their marked areas were read, and whether
/// that is done.
fn waiting() -> MutexGuard<'static, BTreeMap<(String, String), bool>> {
    static WAITING: Mutex<BTreeMap<(String, String), bool>> = Mutex::new(BTreeMap::new());
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// After as many failures the owner is asked, instead of being told to wait.
pub(super) const TRIES: u32 = 3;

struct Unread {
    disks: BTreeSet<String>,
    changed: bool,
    stripe: bool,
    failures: u32,
    sides: Vec<&'static str>,
}

/// Homes, by pool, that couldn't be read. They stay closed until that works or
/// the owner decides, and the rest of the pool goes on.
fn unread() -> MutexGuard<'static, BTreeMap<(String, String), Unread>> {
    static UNREAD: Mutex<BTreeMap<(String, String), Unread>> = Mutex::new(BTreeMap::new());
    UNREAD.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn postponed(pool: &str) -> BTreeSet<String> {
    (unread().keys())
        .filter(|(p, _)| p == pool)
        .map(|(_, home)| home.clone())
        .collect()
}

/// Returns whether it wasn't yet. Other disks make a new attempt worthwhile.
pub(super) fn postpone(pool: &str, home: &str, disks: BTreeSet<String>) -> bool {
    let mut unread = unread();
    let key = (pool.to_owned(), home.to_owned());
    let known = unread.get(&key).map(|known| known.disks == disks);
    if known != Some(true) {
        let next = Unread {
            disks,
            changed: known.is_some(),
            stripe: false,
            failures: 0,
            sides: Vec::new(),
        };
        unread.insert(key, next);
    }
    known.is_none()
}

pub(super) fn failed_stripe(pool: &str, home: &str) -> bool {
    unread()
        .get(&(pool.into(), home.into()))
        .is_some_and(|u| u.stripe && u.failures >= TRIES)
}

pub(super) fn stripe_failure(pool: &str, home: &str, failed: bool) {
    if let Some(u) = unread().get_mut(&(pool.into(), home.into())) {
        u.stripe = failed;
    }
}

/// Whether other disks are connected since the last time this was asked.
pub(super) fn disks_changed(pool: &str, home: &str) -> bool {
    (unread().get_mut(&(pool.to_owned(), home.to_owned())))
        .is_some_and(|unread| std::mem::take(&mut unread.changed))
}

/// Returns whether the owner has to be asked from now on.
fn failed_again(pool: &str, home: &str, sides: Vec<&'static str>) -> bool {
    let mut unread = unread();
    let Some(unread) = unread.get_mut(&(pool.to_owned(), home.to_owned())) else {
        return false;
    };
    unread.failures += 1;
    unread.sides = sides;
    unread.failures == TRIES
}

/// The sides that couldn't be read, once waiting is no answer any more.
pub(super) fn given_up(pool: &str, home: &str) -> Option<Vec<&'static str>> {
    (unread().get(&(pool.to_owned(), home.to_owned())))
        .filter(|unread| unread.failures >= TRIES)
        .map(|unread| unread.sides.clone())
}

pub(super) fn not_postponed(pool: &str, home: &str) {
    unread().remove(&(pool.to_owned(), home.to_owned()));
}

/// Whether any home of the pool is being read, or this one is or has to be and
/// can be expected to open by itself.
pub(super) fn waits(pool: &str, home: Option<&str>) -> bool {
    if home.is_some_and(|home| given_up(pool, home).is_some()) {
        return false;
    }
    (waiting().keys()).any(|(p, h)| p == pool && home.is_none_or(|home| home == h))
        || home.is_some_and(|home| postponed(pool).contains(home))
}

/// Reads the marked areas of a set in the background and opens the pool then.
/// Returns false if the set can be opened now.
pub(super) fn wait_for(
    mount: Option<&IntentMount>,
    pool: &str,
    home: &str,
    volumes: Vec<Volume>,
) -> Result<bool> {
    if let Some(done) = read_already(pool, home) {
        return Ok(!done);
    }
    let mut now = false;
    for v in volumes.iter().filter(|v| !is_broken(&v.name)) {
        now |= match reading(&v.name)? {
            Reading::Done => false,
            Reading::Stopped(_) => true,
            Reading::At => (opened().get(&v.name)).is_none_or(|since| since.elapsed() < PATIENCE),
        };
    }
    let Some(mount) = mount.filter(|_| now) else {
        return Ok(false);
    };
    read_first(mount, pool, home, move || settle(&volumes)).map(|()| true)
}

pub(super) fn read_already(pool: &str, home: &str) -> Option<bool> {
    waiting().get(&(pool.to_owned(), home.to_owned())).copied()
}

pub(super) fn read_first(
    mount: &IntentMount,
    pool: &str,
    home: &str,
    read: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    let key = (pool.to_owned(), home.to_owned());
    let mount = mount.clone();
    waiting().insert(key.clone(), false);
    tracing::info!(
        pool,
        home,
        "what was saved before the power cut is read first"
    );
    std::thread::Builder::new()
        .name("checksums".into())
        .spawn(move || {
            let (pool, home) = &key;
            if let Err(e) = read() {
                tracing::warn!(pool, home, %e, "the checksums were not finished");
            }
            ended(&mount, &key, true);
        })
        .map(drop)
        .map_err(unavailable)
}

/// Reads what couldn't be read earlier, and opens the pool if that worked. Its
/// other homes may be in use, so a failure leaves them alone.
pub(super) fn read_again(
    mount: &IntentMount,
    pool: &str,
    home: &str,
    sides: Vec<&'static str>,
    read: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let key = (pool.to_owned(), home.to_owned());
    waiting().insert(key.clone(), false);
    let result = read();
    let open = if result.is_ok() {
        not_postponed(pool, home);
        true
    } else {
        !stopping() && failed_again(pool, home, sides)
    };
    ended(mount, &key, open);
    result
}

fn ended(mount: &IntentMount, key: &(String, String), open: bool) {
    let pool = &key.0;
    let open = {
        let mut waiting = waiting();
        waiting.insert(key.clone(), true);
        let mut others = (waiting.iter()).filter(|(k, _)| k.0 == *pool && *k != key);
        // The last home of a pool opens all of them.
        if others.clone().any(|(_, done)| !done) {
            return;
        }
        open || others.next().is_some()
    };
    if stopping() {
        return;
    }
    if open {
        open_pool(mount, pool);
    }
    waiting().retain(|(p, _), _| p != pool);
    super::readiness::refresh_soon(mount);
}

fn open_pool(mount: &IntentMount, pool: &str) {
    let end = Instant::now() + Duration::from_secs(10 * 60);
    while !stopping() {
        let result =
            Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT).and_then(|mut s| {
                if s.in_use(pool)? {
                    s.activate(pool, false).map(drop)
                } else {
                    s.activate_at_start(pool)
                }
            });
        match result {
            Err(e) if super::pool_busy(pool) && Instant::now() < end => {
                tracing::debug!(pool, %e, "the pool is opened later");
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(e) => {
                tracing::warn!(pool, %e, "Smart pool offline");
                break;
            }
            Ok(()) => break,
        }
    }
}

/// Closes what is still read when the server shuts down, so that the next start
/// goes on with it. Everything else is left to the system.
pub fn leave_unfinished() -> Result<()> {
    let open = command("dmsetup", &["ls", "--target", "integrity"])?;
    let left: Vec<&str> = (open.lines())
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| (name.starts_with("ezp-") || name.starts_with("ezfm-")) && unfinished(name))
        .collect();
    for name in left {
        for array in arrays(name)? {
            // Fails while a file system or the SSD cache still uses it.
            command("mdadm", &["--stop", &array.to_string_lossy()])?;
        }
        close_unfinished(name)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn a_mirror_that_stays_unreadable_asks_until_other_disks_are_connected() {
    let (pool, home) = ("asks", "home");
    let disks = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
    assert!(postpone(pool, home, disks(&["ssd", "hdd"])));
    assert!(!failed_again(pool, home, vec!["hdd"]));
    assert!(!failed_again(pool, home, vec!["hdd"]));
    assert!(waits(pool, Some(home)));
    assert!(failed_again(pool, home, vec!["hdd"]));
    assert!(!postpone(pool, home, disks(&["ssd", "hdd"])));
    assert_eq!(given_up(pool, home), Some(vec!["hdd"]));
    assert!(!waits(pool, Some(home)));
    assert!(!postpone(pool, home, disks(&["ssd"])));
    assert!(disks_changed(pool, home) && !disks_changed(pool, home));
    assert!(waits(pool, Some(home)));
    not_postponed(pool, home);
}

#[cfg(test)]
#[test]
fn finds_the_part_of_a_volume_and_what_is_left_to_read() {
    let mut raw = [0; 512];
    raw[..8].copy_from_slice(b"integrt\0");
    raw[9] = 17;
    raw[10] = 4;
    raw[12] = 41;
    raw[17] = 0x10;
    raw[24] = 6;
    raw[28] = 3;
    raw[29] = 14;
    let header = Header::parse(&raw).unwrap();
    assert_eq!(header.marked(), Some(AREA_SECTORS));
    assert!(!header.settled());
    let (start, data, end) = header.part(65712).unwrap();
    assert!((start, data, end) == (2010, 2026, 18410) && (data + 65712 / 8) == 10240);
    assert_eq!(header.sector(10240).unwrap(), 65712);
    assert_eq!(header.sector(end + 16).unwrap(), 1 << 17);
    assert_eq!(position("0 9 integrity 0 4096 128").unwrap(), Some(128));
    assert_eq!(position("0 9 integrity 0 4096 4096").unwrap(), None);
    assert_eq!(position("0 9 integrity 0 4096 -").unwrap(), None);
}
