//! Incremental parity growth: records verified-erased extent before growing the array into it.
use super::journal::Journal;
use super::parity::{self, reshape::sys, session};
use super::records::{Layout, ParitySet};
use super::{IntentMount, Result, Store, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Older servers must not open a pool that carries this.
const MIN_READER: u32 = 5;

/// How much is erased before the home can be used.
const FRONT: u64 = if cfg!(feature = "m0-guest") { 2 } else { 32 } << 30;

/// More than the header of the array takes on any disk.
const HEADER: u64 = 256 << 20;

/// Old headers can be here, and mdadm reads it before it uses a disk.
pub(super) const TAIL: u64 = 4 << 20;

pub(super) const OWNER: &str = "smart-parity-ready";

pub(super) const NOT_YET: &str = "The disks of this pool are still being prepared. You can use your folders, but the disks and the SSD cache can only be changed when that is done.";

/// How far the volumes of a set are erased and read back. It is gone once they
/// are completely.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    min_reader: u32,
    pub bytes: u64,
}

impl Ready {
    pub(super) fn new(bytes: u64) -> Self {
        Self {
            min_reader: MIN_READER,
            bytes,
        }
    }

    pub(super) fn valid(&self, set: &ParitySet) -> bool {
        self.min_reader == MIN_READER
            && self.bytes > HEADER
            && self.bytes <= whole(set)
            && self.bytes.is_multiple_of(4096)
            && set.extra_tiers.is_empty()
            && !set.dual()
    }
}

/// The part of new volumes that is erased first, if they are large enough.
pub(super) fn front(member_bytes: u64) -> Option<u64> {
    (member_bytes > 2 * FRONT).then_some(FRONT)
}

/// The part of the volume of a new disk that is erased before the array fills
/// the rest. The disk only counts once that is done.
pub(super) fn replacement_front(set: &ParitySet, member_bytes: u64) -> Option<u64> {
    match &set.ready {
        Some(ready) => Some(ready.bytes),
        None => (member_bytes > 2 * HEADER).then_some(HEADER),
    }
}

fn whole(set: &ParitySet) -> u64 {
    let sectors = set.members.iter().map(|m| m.provided_data_sectors).min();
    sectors.unwrap_or(0) * 512
}

/// What the array may take of each disk, in KiB as mdadm wants it.
pub(super) fn array_kib(ready: u64) -> u64 {
    let stripe = parity::RAID5_CHUNK_BYTES;
    ready.saturating_sub(HEADER) / stripe * stripe / 1024
}

fn wanted_kib(set: &ParitySet, ready: u64) -> u64 {
    if ready < whole(set) {
        return array_kib(ready);
    }
    array_kib(ready + HEADER - set.data_offset_sectors * 512)
}

/// Doubles, so that a large disk needs few steps.
fn next(set: &ParitySet, ready: u64) -> u64 {
    let (next, whole) = (ready * 2, whole(set));
    if next + next / 2 >= whole {
        whole
    } else {
        next
    }
}

/// Whether an array that takes `sectors` of each disk stays in the erased part.
pub(super) fn covers(set: &ParitySet, sectors: Option<u64>) -> bool {
    set.ready.as_ref().is_none_or(|ready| {
        sectors.is_some_and(|n| (n + set.data_offset_sectors) * 512 <= ready.bytes)
    })
}

/// Disks can only be changed when all of them are prepared.
pub(super) fn require_done(layout: &Layout) -> Result<()> {
    require(
        layout
            .parity_sets
            .iter()
            .all(|set| set.ready.is_none() || layout.home_given_up(&set.fs_uuid)),
        NOT_YET,
    )
}

/// The part after what is ready, as far as it is done. The disks don't carry
/// this, so another server starts it again.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Step {
    from: u64,
    to: u64,
    disks: BTreeMap<String, Done>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Done {
    dm_uuid: String,
    erased: u64,
    read: u64,
}

impl Step {
    pub(super) fn advances(&self, before: &Self) -> bool {
        self.from == before.from
            && self.to == before.to
            && self.disks.len() == before.disks.len()
            && self.disks.iter().all(|(id, disk)| {
                before.disks.get(id).is_some_and(|old| {
                    disk.dm_uuid == old.dm_uuid
                        && self.from <= old.read
                        && old.read <= disk.read
                        && old.erased <= disk.erased
                        && disk.read <= disk.erased
                        && disk.erased <= self.to
                })
            })
    }
}

pub(super) fn path(pool: &str, home: &str) -> String {
    format!("pools/{pool}/parity-ready-{home}")
}

fn step(j: &Journal, pool: &str, set: &ParitySet, from: u64) -> Step {
    let to = next(set, from);
    let saved = j.single::<Step>(&path(pool, &set.home_id)).ok();
    let mut step = saved
        .filter(|s| s.from == from && s.to == to)
        .unwrap_or_default();
    (step.from, step.to) = (from, to);
    let old = std::mem::take(&mut step.disks);
    for m in &set.members {
        let done = old.get(&m.member_guid).filter(|d| d.dm_uuid == m.dm_uuid);
        let new = Done {
            dm_uuid: m.dm_uuid.clone(),
            erased: from,
            read: from,
        };
        step.disks
            .insert(m.member_guid.clone(), done.cloned().unwrap_or(new));
    }
    step
}

/// How much of the set is prepared, in percent.
pub(super) fn percent(j: &Journal, pool: &str, set: &ParitySet) -> Option<u64> {
    let ready = set.ready.as_ref()?.bytes;
    let disks = step(j, pool, set, ready).disks;
    let done: u64 = disks.values().map(|d| d.erased + d.read).sum();
    Some((done.saturating_mul(100) / (whole(set) * 2 * disks.len() as u64).max(1)).min(99))
}

static RUNNING: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

fn unprepared(s: &Store) -> Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for pool in s.enrolled_pools()? {
        if let Ok(Some(layout)) = super::absence::known_layout(&s.journal, &pool)
            && layout.parity_sets.iter().all(|p| p.ready.is_none())
        {
            continue;
        }
        let Ok(layout) = s.verified_layout(&pool) else {
            continue;
        };
        let sets = layout.parity_sets.iter().filter(|p| p.ready.is_some());
        found.extend(sets.map(|p| (pool.clone(), p.home_id.clone())));
    }
    Ok(found)
}

/// Goes on with every set that isn't completely prepared.
pub(super) fn resume(mount: &IntentMount) -> Result<()> {
    let mut s = Store::review(mount.clone())?;
    // Only a choice. `advance` looks again with the lock.
    let found = s.without_lock(super::pool_check::STORE_WAIT, unprepared)??;
    drop(s);
    for key in found {
        let running = || RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if !running().insert(key.clone()) {
            continue;
        }
        let mount = mount.clone();
        std::thread::spawn(move || {
            let (pool, home) = &key;
            let done = loop {
                match advance(&mount, pool, home) {
                    Ok(true) => {}
                    done => break done.map(drop),
                }
            };
            if let Some(e) = super::news(pool, "ready", &done) {
                tracing::warn!(pool, %e, "the rest of the disks is prepared later");
            }
            running().remove(&key);
        });
    }
    Ok(())
}

/// Does what comes next. Returns false when it has to wait or is done.
fn advance(mount: &IntentMount, pool: &str, home: &str) -> Result<bool> {
    let Some((layout, set)) = current(&open(mount)?, pool, home)? else {
        return Ok(false);
    };
    let Some(ready) = set.ready.as_ref().map(|r| r.bytes) else {
        return Ok(false);
    };
    let journal = Journal::pin(mount.clone(), false)?;
    if super::pool_busy(pool) || !session::healthy_open(&journal, pool, &set)? {
        return Ok(false);
    }
    let wanted = wanted_kib(&set, ready);
    if array(pool, &set)? < wanted {
        let _lease = super::acquire_pool_lease(pool, OWNER)?;
        super::pause("ready-before-grow");
        let grown = session::change_in_use(&journal, pool, &set, || {
            parity::grow_array(pool, &set, wanted)
        });
        super::pause("ready-grown");
        if parity::unprotected(pool, &set).unwrap_or(false) {
            // The check of the closed set puts the bitmap back.
            session::fence_for_check(&journal, pool, &set)?;
            return grown.map(|()| false);
        }
        session::settle(mount, pool, &set)?;
        grown?;
        session::require_in_use(&journal, pool, &set)?;
    }
    // An interruption can have left the file system smaller than the array.
    super::keep::fill_device(&parity::mount_path(pool, home), false)?;
    if ready >= whole(&set) {
        commit(mount, pool, &set, None)?;
        return journal.consume(&path(pool, home)).map(|_| false);
    }
    let step = step(&journal, pool, &set, ready);
    let to = step.to;
    erase(&journal, pool, &layout, &set, step)?;
    super::pause("ready-erased");
    commit(mount, pool, &set, Some(Ready::new(to))).map(|()| true)
}

fn open(mount: &IntentMount) -> Result<Store> {
    Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)
}

/// The pool, if nothing else has to happen to it first.
pub(super) fn idle(s: &Store, pool: &str) -> Result<Option<Layout>> {
    let h = s.history(pool)?;
    if h.destroyed || !h.settled() || h.tip().is_none() || s.pending_job(pool)?.is_some() {
        return Ok(None);
    }
    let layout = *s.verified_layout(pool)?;
    if layout.needs_repair()
        || s.has_active_job(pool)?
        || parity::reshape::pending_job(&s.journal, pool)?.is_some()
        || parity::rebuild::current(&s.journal, pool, &layout)?.is_some()
    {
        return Ok(None);
    }
    Ok(Some(layout))
}

/// The set, if nothing else has to happen to its pool first.
pub(super) fn current(s: &Store, pool: &str, home: &str) -> Result<Option<(Layout, ParitySet)>> {
    let Some(layout) = idle(s, pool)? else {
        return Ok(None);
    };
    let set = layout.parity_sets.iter().find(|p| p.home_id == home);
    let set = set.filter(|p| p.absent().is_empty() && !layout.home_given_up(&p.fs_uuid));
    let set = set.cloned();
    Ok(set.map(|set| (layout, set)))
}

/// What the array takes of each disk now, in KiB.
pub(super) fn array(pool: &str, set: &ParitySet) -> Result<u64> {
    sys(
        &parity::md_device_path(pool, &set.home_id),
        "component_size",
    )?
    .parse()
    .map_err(invalid)
}

fn commit(mount: &IntentMount, pool: &str, set: &ParitySet, ready: Option<Ready>) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, OWNER)?;
    let mut s = open(mount)?;
    let mut next = current(&s, pool, &set.home_id)?
        .filter(|(_, now)| now == set)
        .map(|(layout, _)| layout)
        .ok_or_else(|| invalid("the pool changed while its disks were prepared"))?;
    let digest = super::records::digest(format!("ready:{}:{ready:?}", set.home_id).as_bytes());
    for p in &mut next.parity_sets {
        if p.home_id == set.home_id {
            p.ready.clone_from(&ready);
        }
    }
    let base = s.history(pool)?.tip().cloned();
    let base = base.ok_or_else(|| invalid("missing pool head"))?;
    let disks = (next.members.iter().cloned())
        .map(super::media::RecordDisk::open)
        .collect::<Result<Vec<_>>>()?;
    s.commit(
        pool,
        Some(&base),
        enzimos_server_protocol::SmartOperation::SmartPoolGrow,
        &digest,
        &next,
        &disks,
    )?;
    drop(disks);
    s.advance_live(&base)
}

/// All disks at the same time.
fn erase(j: &Journal, pool: &str, layout: &Layout, set: &ParitySet, step: Step) -> Result<()> {
    let (from, to) = (step.from, step.to);
    let disks = step.disks.clone();
    let step = Mutex::new(step);
    let one = |guid: &str, mut done: Done| -> Result<()> {
        let name = parity::dm_name(pool, guid, &set.home_id);
        let save = |done: &Done| {
            let mut step = step.lock().map_err(unavailable)?;
            step.disks.insert(guid.to_owned(), done.clone());
            j.save_preparation(pool, &set.home_id, &step)
        };
        let range = |at: u64| (at + parity::ZERO_PROOF_RANGE_BYTES).min(to);
        while done.erased < to {
            let end = range(done.erased);
            pass(
                pool,
                layout,
                set,
                &name,
                &done.dm_uuid,
                (done.erased, end),
                true,
            )?;
            done.erased = end;
            save(&done)?;
        }
        while done.read < to {
            let end = range(done.read);
            pass(
                pool,
                layout,
                set,
                &name,
                &done.dm_uuid,
                (done.read, end),
                false,
            )?;
            done.read = end;
            save(&done)?;
        }
        Ok(())
    };
    require(
        array(pool, set)? * 1024 + set.data_offset_sectors * 512 <= from,
        "the array is larger than what is ready",
    )?;
    std::thread::scope(|scope| {
        let all: Vec<_> = disks
            .iter()
            .map(|(guid, done)| scope.spawn(|| one(guid, done.clone())))
            .collect();
        let all = all.into_iter().map(|disk| {
            disk.join()
                .unwrap_or_else(|_| Err(unavailable("preparing a disk ended badly")))
        });
        all.collect::<Vec<_>>().into_iter().collect()
    })
}

/// Writes zeros to a range of a mapping in use, or reads them back. The mapping
/// is only held for a moment, so whoever has to close it can.
fn pass(
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    name: &str,
    dm_uuid: &str,
    (mut at, end): (u64, u64),
    write: bool,
) -> Result<()> {
    const PART: u64 = 64 << 20;
    let md = parity::md_device_path(pool, &set.home_id);
    let from = set.ready.as_ref().map_or(u64::MAX, |r| r.bytes);
    require(at >= from, "refusing to erase a part in use")?;
    while at < end {
        let waits = Instant::now();
        while super::pool_busy(pool) {
            require(waits.elapsed().as_secs() < 60, "the pool is busy")?;
            std::thread::sleep(Duration::from_secs(1));
        }
        super::expand::go_on(pool, layout, 0)?;
        let (used, started) = (requests(&md)?, Instant::now());
        let to = (at + PART).min(end);
        let mapper = format!("/dev/mapper/{name}");
        let file = File::options()
            .read(!write)
            .write(write)
            .custom_flags(libc::O_DIRECT)
            .open(&mapper)
            .map_err(unavailable)?;
        let dev = file.metadata().map_err(unavailable)?.rdev();
        let dev = format!("{}:{}", libc::major(dev), libc::minor(dev));
        let uuid = std::fs::read_to_string(format!("/sys/dev/block/{dev}/dm/uuid"));
        require(
            uuid.map_err(unavailable)?.trim() == dm_uuid,
            "a different volume is open",
        )?;
        if write {
            parity::write_zeros(&file, at, to)?;
            file.sync_data().map_err(unavailable)?;
        } else {
            parity::read_zeros(&file, &mapper, at, to)?;
        }
        drop(file);
        at = to;
        if requests(&md)? != used {
            // People use the disks, so they get at least half of the time.
            std::thread::sleep(started.elapsed().min(Duration::from_secs(10)));
        }
    }
    Ok(())
}

/// Reads and writes that the array finished.
fn requests(md: &str) -> Result<u64> {
    let real = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = real
        .file_name()
        .ok_or_else(|| invalid("invalid md device"))?;
    let stat = std::path::Path::new("/sys/block").join(name).join("stat");
    let stat = std::fs::read_to_string(stat).map_err(unavailable)?;
    let field = |n| {
        stat.split_whitespace()
            .nth(n)
            .and_then(|v| v.parse::<u64>().ok())
    };
    field(0)
        .zip(field(4))
        .map(|(read, written)| read + written)
        .ok_or_else(|| invalid("unreadable array statistics"))
}

#[test]
fn an_array_grows_to_its_full_size_and_never_past_what_is_erased() {
    use super::records::{ParityMember, ParitySetState};
    let member = |guid: &str| ParityMember {
        absent: Default::default(),
        member_guid: guid.into(),
        lv_uuid: guid.into(),
        dm_uuid: guid.into(),
        provided_data_sectors: 39_062_500_000,
        sector_size: 4096,
        tag_size: 4,
        journal_size: parity::DEFAULT_JOURNAL_BYTES,
        verified: true,
    };
    let mut set = ParitySet {
        home_id: "home".into(),
        md_uuid: "md".into(),
        fs_uuid: "fs".into(),
        data_offset_sectors: 264_192,
        chunk_bytes: parity::RAID5_CHUNK_BYTES,
        member_bytes: 20_000_000_000_000,
        state: ParitySetState::Ready,
        policy: super::policy::LayoutPolicy {
            recipe: super::policy::Recipe::Parity { p: 1 },
            scope: super::policy::DiskScope::Auto,
            media: super::policy::MediaFilter::Any,
            cache: None,
        },
        members: ["a", "b", "c"].map(member).to_vec(),
        extra_tiers: vec![],
        ready: None,
        marks: None,
    };
    let mut ready = front(set.member_bytes).unwrap();
    let mut size = 0;
    loop {
        set.ready = Some(Ready::new(ready));
        assert!(set.ready.as_ref().unwrap().valid(&set));
        let sectors = wanted_kib(&set, ready) * 2;
        assert!(sectors > size && covers(&set, Some(sectors)));
        size = sectors;
        if ready == whole(&set) {
            break;
        }
        let more = next(&set, ready);
        assert!(more == whole(&set) || more >= 2 * ready);
        assert!(!covers(&set, Some(wanted_kib(&set, more) * 2)));
        ready = more;
    }
    let left = whole(&set) - (size + set.data_offset_sectors) * 512;
    assert!(left < parity::RAID5_CHUNK_BYTES);
    let raw = super::records::encode(&set).unwrap();
    assert!(super::records::is_newer(&raw));
    set.ready = None;
    assert!(!super::records::is_newer(
        &super::records::encode(&set).unwrap()
    ));
}

#[test]
fn preparation_progress_keeps_the_same_range_and_mappings() {
    let mut before = Step {
        from: 1,
        to: 4,
        ..Step::default()
    };
    before.disks.insert(
        "a".into(),
        Done {
            dm_uuid: "disk".into(),
            erased: 2,
            read: 1,
        },
    );
    let mut next = Step {
        from: 1,
        to: 4,
        disks: before.disks.clone(),
    };
    next.disks.get_mut("a").unwrap().read = 2;
    assert!(next.advances(&before));
    assert!(!before.advances(&next));
    next.to = 8;
    assert!(!next.advances(&before));
    next.to = 4;
    next.disks.get_mut("a").unwrap().dm_uuid = "other".into();
    assert!(!next.advances(&before));
}
