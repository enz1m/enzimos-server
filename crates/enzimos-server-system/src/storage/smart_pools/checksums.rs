//! The checksum layer (dm-integrity) of a volume. Every place that opens one
//! for use goes through here, because the options have to be the same.
//!
//! A volume of a set with `Marks` writes data once. It marks an area before
//! the first write there, and after a power cut the kernel computes the
//! checksums of the marked areas again. A sector in them that can't be read
//! makes the kernel refuse the whole volume, so md only starts once they were
//! read or enough time passed, and such sectors are replaced before that.
use super::linux::{command, lvm_on, mutate_pv};
use super::records::{Member, ParitySet, ParitySetState};
use super::writers::cohort::stopping;
use super::{IntentMount, Result, Store, invalid, require, unavailable};
use enzimos_server_protocol::SmartOperation;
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

pub(super) fn open_with(volume: &str, name: &str, options: &[&str]) -> Result<()> {
    let mut args = vec!["open", "--buffer-sectors", "128"];
    args.extend(options);
    args.extend([volume, name]);
    command("integritysetup", &args).map(drop)
}

/// Whether a volume that isn't open was cut off while it had marks.
pub(super) fn cut_off(volume: &str) -> Result<bool> {
    Ok(Header::read(volume)?.is_some_and(|h| h.marked().is_some()))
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
}

const RECALCULATING: u32 = 2;
const DIRTY_BITMAP: u32 = 4;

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
    let mut many = Box::new(Block([0; MANY as usize * 4096]));
    let mut at = start;
    while at < end && found.len() <= FEW {
        let next = (at + MANY).min(end);
        let part = &mut many.0[..(next - at) as usize * 4096];
        if refused(file.read_exact_at(part, at * 4096))? {
            for block in at..next {
                if refused(file.read_exact_at(&mut Block([0; 4096]).0, block * 4096))? {
                    found.push(block);
                }
            }
        }
        at = next;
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

pub(super) fn can_mark(set: &ParitySet) -> bool {
    set.marks.is_none()
        && set.state == ParitySetState::Ready
        && set.absent().is_empty()
        && (set.members.iter()).all(|m| m.sector_size == 4096 && m.tag_size == 4)
}

/// Gives the sets of a pool marks before anything of it is opened.
pub(super) fn mark_sets(s: &mut Store, pool: &str) -> Result<()> {
    let Some(marks) = chosen() else { return Ok(()) };
    if !s.enrolled_pools()?.iter().any(|p| p == pool) || s.history(pool)?.tip().is_none() {
        return Ok(());
    }
    let homes: Vec<String> = (s.verified_layout(pool)?.parity_sets.iter())
        .filter(|set| can_mark(set))
        .map(|set| set.home_id.clone())
        .collect();
    for home in homes {
        let Some((mut next, set)) = super::ready::current(s, pool, &home)? else {
            continue;
        };
        if !next.local.missing.is_empty() || super::parity::opened(pool, &set)? {
            continue;
        }
        for p in next.parity_sets.iter_mut().filter(|p| p.home_id == home) {
            p.marks = Some(marks.clone());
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
        tracing::info!(pool, home, "parity set writes data once from now on");
    }
    Ok(())
}

/// Homes, by pool, that open once their marked areas were read, and whether
/// that is done.
fn waiting() -> MutexGuard<'static, BTreeMap<(String, String), bool>> {
    static WAITING: Mutex<BTreeMap<(String, String), bool>> = Mutex::new(BTreeMap::new());
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this home, or any of the pool, still waits.
pub(super) fn waits(pool: &str, home: Option<&str>) -> bool {
    (waiting().keys()).any(|(p, h)| p == pool && home.is_none_or(|home| home == h))
}

/// Reads the marked areas of a set in the background and opens the pool then.
/// Returns false if the set can be opened now.
pub(super) fn wait_for(
    mount: Option<&IntentMount>,
    pool: &str,
    home: &str,
    volumes: Vec<Volume>,
) -> Result<bool> {
    let key = (pool.to_owned(), home.to_owned());
    if let Some(done) = waiting().get(&key) {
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
    let Some(mount) = mount.filter(|_| now).cloned() else {
        return Ok(false);
    };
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
            if let Err(e) = settle(&volumes) {
                tracing::warn!(pool, home, %e, "the checksums were not finished");
            }
            {
                let mut waiting = waiting();
                waiting.insert(key.clone(), true);
                // The last home of a pool opens all of them.
                if waiting.iter().any(|((p, _), done)| p == pool && !done) {
                    return;
                }
            }
            if !stopping() {
                open_pool(&mount, pool);
                waiting().retain(|(p, _), _| p != pool);
                super::readiness::refresh_soon(&mount);
            }
        })
        .map_err(unavailable)?;
    Ok(true)
}

fn open_pool(mount: &IntentMount, pool: &str) {
    let end = Instant::now() + Duration::from_secs(10 * 60);
    while !stopping() {
        let result = Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)
            .and_then(|mut s| s.activate_at_start(pool));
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
        .filter(|name| name.starts_with("ezp-") && unfinished(name))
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
