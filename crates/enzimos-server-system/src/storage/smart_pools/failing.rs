//! A connected disk that lost writes of a mirrored home while its other copies
//! have everything. The owner can have the pool go on without it. It then
//! leaves like one that was unplugged, and stays out until it is added again.
use super::backend::disk_name;
use super::journal::Journal;
use super::linux::{command, mounted};
use super::writers::recent;
use super::{Area, IntentMount, Layout, Member, RecordDisk, Refusal, Result, Store};
use super::{absence, activation, damage};
use super::{invalid, pool_check, require, silent_disk, ssd_tier, unavailable, workloads};
use crate::storage::silent;
use crate::storage::state::StateFiles;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CHANGED: &str = "This disk can't leave the pool any more. Look at the pool again.";
const OTHERS: &str = "Another copy of these folders has errors as well, so the pool still needs this disk. Check the files first.";
const CACHE: &str = "This disk is also part of an SSD cache, so the pool can't go on without it while it is connected. Shut the server down, take this disk out and start again.";
const CHECKING: &str = "The server is just checking this disk. Try again in a minute.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Waits,
    /// It is on record and counts as lost from here on.
    Leaves,
    Refused,
}

struct Asked {
    pool: String,
    disk: String,
    seq: String,
    step: Step,
}

/// What the owner decided until the loss watcher has done it.
static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

/// The pools that go on without a disk right now, and that disk.
static LEAVING: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

struct Leaving(String);

impl Leaving {
    fn begin(pool: &str, disk: &str) -> Result<Self> {
        let mut all = LEAVING.lock().map_err(unavailable)?;
        require(!all.contains_key(pool), "Another disk is just leaving.")?;
        all.insert(pool.to_owned(), disk.to_owned());
        super::super::error_time::changed();
        Ok(Self(pool.to_owned()))
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        let mut all = LEAVING.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.0);
        super::super::error_time::changed();
    }
}

/// The disk that this pool is just going on without. That can take as long as
/// the disk keeps requests waiting, so only this pool is busy meanwhile.
pub(super) fn leaving(pool: &str) -> Option<String> {
    let all = LEAVING.lock().unwrap_or_else(|e| e.into_inner());
    all.get(pool).cloned()
}

/// The connected disk of each pool that refused its newest record, and its
/// connection. Each start writes a record, so this needs no place on disk.
static REFUSED: Mutex<BTreeMap<String, (String, String)>> = Mutex::new(BTreeMap::new());

/// Remembers a disk that can be read but refuses the records of its pool.
pub(super) fn note_refusal(pool: &str, disk: &RecordDisk, e: Refusal) -> Refusal {
    let m = &disk.member;
    let Some(seq) = seq(m).filter(|_| disk.refuses_writes()) else {
        return e;
    };
    tracing::warn!(pool, disk = %m.records_guid, %e, "a disk refuses the pool records");
    let mut all = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    all.insert(pool.to_owned(), (m.records_guid.clone(), seq));
    super::super::error_time::changed();
    invalid(format!(
        "{} can be read, but nothing can be saved on it. Until the pool goes on without this disk, nothing in the pool can be changed. Open the pool on the Storage page.",
        disk_name(m)
    ))
}

pub(super) fn forget_refusal(pool: &str) {
    let mut all = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    all.remove(pool);
}

pub(super) fn refusal(pool: &str) -> Option<(String, String)> {
    let all = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    all.get(pool).cloned()
}

fn asked_now() -> std::sync::MutexGuard<'static, Option<Asked>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn path(pool: &str) -> String {
    format!("pools/{pool}/failed-disks")
}

/// The disks that left, and their homes whose other copies have everything.
pub(super) fn on_record(j: &Journal, pool: &str) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let path = path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(BTreeMap::new())
    }
}

/// The disks that left because they lost writes. They are never used as they
/// are again.
pub(super) fn left(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    Ok(on_record(j, pool)?.into_keys().collect())
}

/// Changes each time a disk is connected.
pub(super) fn seq(m: &Member) -> Option<String> {
    let dev = std::fs::canonicalize(&m.connected_disk().ok()?.by_id).ok()?;
    let seq = Path::new("/sys/class/block").join(dev.file_name()?);
    let seq = std::fs::read_to_string(seq.join("diskseq")).ok()?;
    Some(seq.trim().to_owned())
}

fn member<'a>(layout: &'a Layout, disk: &str) -> Option<&'a Member> {
    layout.members.iter().find(|m| m.records_guid == disk)
}

fn live_mirrors(layout: &Layout) -> impl Iterator<Item = &Area> {
    layout
        .areas
        .iter()
        .filter(|a| a.legs.len() > 1 && !layout.home_given_up(&a.fs_uuid))
}

/// The mirrors on this disk.
fn mirrors<'a>(layout: &'a Layout, disk: &str) -> impl Iterator<Item = &'a Area> {
    let areas = live_mirrors(layout);
    areas.filter(move |a| a.legs.iter().any(|g| g == disk))
}

/// Whether the other disks of this open home took every write.
fn others_whole(j: &Journal, pool: &str, layout: &Layout, a: &Area, disk: &str) -> Result<bool> {
    let root = activation::path(pool, &a.fs_uuid);
    if layout.caches(&a.fs_uuid).next().is_some()
        || !mounted(&root, &a.fs_uuid, 5)?
        || damage::stopped(&root)?
        || !damage::only_disk_errors(j, pool, &a.fs_uuid)?
    {
        return Ok(false);
    }
    let Some(own) = a.devices.get(disk).map(|d| d.devid) else {
        return Ok(false);
    };
    let devices = a.devices.values().map(|d| d.devid).collect();
    let mut others = a.legs.iter().filter(|leg| *leg != disk);
    Ok(recent::others_clean(&a.fs_uuid, own, &devices)?
        && others.all(|leg| member(layout, leg).is_some_and(absence::attached)))
}

/// The disks that md dropped from Fast mirrors. A side of several disks doesn't
/// tell which of them failed.
pub(super) fn stopped_disks(layout: &Layout, stopped: &ssd_tier::StoppedSides) -> BTreeSet<String> {
    let mirrors = layout.fast_mirrors.iter();
    let mirrors = mirrors.filter(|fm| !layout.home_given_up(&fm.fs_uuid));
    let sides = mirrors.filter_map(|fm| {
        let disks = stopped.get(&fm.home_id)?;
        let side = [&fm.ssd_side, &fm.hdd_side].contains(&disks);
        (side && disks.len() == 1).then_some(disks)
    });
    sides.flatten().cloned().collect()
}

/// The only disk that lost writes, if something takes no saves because of that and
/// every other copy of the homes on it is complete.
fn find(j: &Journal, pool: &str) -> Result<Option<(Layout, Member)>> {
    let reported = damage::reported(j, pool)?;
    let stopped = ssd_tier::stopped_sides(pool, j)?;
    let refusal = refusal(pool);
    if reported.is_empty() && stopped.is_empty() && refusal.is_none()
        || !absence::incident(j, pool)?.is_empty()
    {
        return Ok(None);
    }
    let Some(layout) = absence::known_layout(j, pool)? else {
        return Ok(None);
    };
    let mut found = stopped_disks(&layout, &stopped);
    let refusal = refusal.filter(|(disk, connected)| {
        member(&layout, disk).and_then(seq).as_ref() == Some(connected)
    });
    found.extend(refusal.map(|(disk, _)| disk));
    let dropped = found.clone();
    for a in live_mirrors(&layout) {
        let lost = recent::lost_writes(&a.fs_uuid).unwrap_or_default();
        let disks = a.devices.iter().filter(|(_, d)| lost.contains(&d.devid));
        found.extend(disks.map(|(disk, _)| disk.clone()));
    }
    let (Some(disk), true) = (found.pop_first(), found.is_empty()) else {
        return Ok(None);
    };
    let closed = dropped.contains(&disk)
        || mirrors(&layout, &disk).any(|a| reported.contains_key(&a.fs_uuid));
    let Some(m) = member(&layout, &disk).filter(|m| closed && absence::attached(m)) else {
        return Ok(None);
    };
    for a in mirrors(&layout, &disk) {
        if !others_whole(j, pool, &layout, a, &disk)? {
            return Ok(None);
        }
    }
    let m = m.clone();
    Ok(Some((layout, m)))
}

/// Lets the owner go on without a disk that keeps a home closed. Without a
/// button if folders have their only copy there.
pub(super) fn offer(s: &Store, state: &StateFiles, pool: &str) -> Result<Option<Value>> {
    if leaving(pool).is_some() {
        return Ok(None);
    }
    let Some((layout, m)) = find(&s.journal, pool)? else {
        return Ok(None);
    };
    let disk = &m.records_guid;
    let needed = absence::only_copies(&layout, disk);
    // A check would end first, and everything is looked at again then.
    if needed.is_empty()
        && !super::pool_reading(pool)
        && let Err(e) = silent_disk::can_go(s, pool, &m, &homes(&layout, disk))
    {
        tracing::debug!(pool, %e, "a disk that lost writes is still needed");
        return Ok(None);
    }
    let (vms, apps) = workloads::on_disk(state, pool, &layout, disk);
    let mut mirrors = layout.fast_mirrors.iter();
    let in_mirror = mirrors.any(|fm| fm.ssd_side.contains(disk) || fm.hdd_side.contains(disk));
    Ok(Some(json!({
        "member": disk,
        "name": format!("{} ({})", m.disk.model.trim(), m.disk.serial),
        "seq": seq(&m),
        "needed": needed
            .iter()
            .map(|(name, deleted)| json!({"name": name, "deleted": deleted}))
            .collect::<Vec<_>>(),
        "cache": caches_saves(pool, &layout, disk),
        "mirror": in_mirror,
        "vms": vms,
        "apps": apps,
    })))
}

/// Whether the owner's request fits what the page offers. A check closes its
/// home for a moment and nothing can be told then, so `leave` looks again.
pub(super) fn may_leave(s: &Store, state: &StateFiles, pool: &str, asked: &Value) -> Result<()> {
    let reading = super::pool_reading(pool);
    let (disk, connected) = (asked["member"].as_str(), asked["seq"].as_str());
    require(disk.is_some() && connected.is_some(), CHANGED)?;
    match offer(s, state, pool) {
        Ok(Some(offer)) => {
            require(
                offer["member"] == asked["member"]
                    && offer["seq"] == asked["seq"]
                    && offer["needed"] == json!([]),
                CHANGED,
            )?;
            require(offer["cache"] == json!(false), CACHE)
        }
        Ok(None) | Err(_) if reading => {
            let layout = absence::known_layout(&s.journal, pool)?;
            let m = layout.as_ref().and_then(|l| member(l, disk?));
            require(m.and_then(seq).as_deref() == connected, CHANGED)
        }
        Ok(None) => Err(invalid(CHANGED)),
        Err(e) => Err(e),
    }
}

/// The pool would wait for it: nothing proves what the other SSD has.
fn caches_saves(pool: &str, layout: &Layout, disk: &str) -> bool {
    layout
        .cache_attachments
        .iter()
        .any(|ca| ssd_tier::holds_cached_saves(ca, disk, ssd_tier::broken_cache_ssd(pool, ca)))
}

fn homes(layout: &Layout, disk: &str) -> BTreeSet<String> {
    let homes = mirrors(layout, disk);
    homes.map(|a| a.fs_uuid.clone()).collect()
}

/// The disk of the review, if it is still the same one and can still go.
fn reviewed(s: &Store, pool: &str, disk: &str, connected: &str) -> Result<(Layout, Member)> {
    let (layout, m) = find(&s.journal, pool)?.ok_or_else(|| invalid(OTHERS))?;
    require(
        m.records_guid == disk && seq(&m).as_deref() == Some(connected),
        CHANGED,
    )?;
    require(absence::only_copies(&layout, disk).is_empty(), CHANGED)?;
    require(!caches_saves(pool, &layout, disk), CACHE)?;
    silent_disk::can_go(s, pool, &m, &homes(&layout, disk))?;
    Ok((layout, m))
}

/// Has the pool go on without this disk. The caller holds no lock: the disk
/// can keep everything here waiting.
pub(super) fn leave(mount: &IntentMount, pool: &str, disk: &str, connected: &str) -> Result<()> {
    require(
        crate::update::automation_ready(),
        "The server is still confirming the update. Try again in a few minutes.",
    )?;
    let _leaving = Leaving::begin(pool, disk)?;
    let open = || Store::open_wait(mount.clone(), Duration::from_secs(60));
    let j = Journal::pin(mount.clone(), false)?;
    let end = Instant::now() + Duration::from_secs(60);
    let (layout, _) = once_shown(end, || super::pool_reading(pool), || find(&j, pool))?;
    let lease = end_check(pool, &homes(&layout, disk), end)?;
    let (layout, m) = reviewed(&open()?, pool, disk, connected)?;
    let dev = std::fs::canonicalize(&m.connected_disk()?.by_id).map_err(unavailable)?;
    let name = dev.file_name().unwrap_or_default().to_string_lossy();
    require(
        !silent::unanswered(Duration::from_secs(5)).contains_key(&*name),
        "This disk doesn't answer right now. Try again in a minute, or unplug it.",
    )?;
    let reported = damage::reported(&j, pool)?;
    for a in mirrors(&layout, disk).filter(|a| reported.contains_key(&a.fs_uuid)) {
        // Only a write shows whether the others still take one.
        save_once(&activation::path(pool, &a.fs_uuid))?;
    }
    let s = open()?;
    let refused = refusal(pool).is_some_and(|(refused, _)| refused == disk);
    if refused && super::media::records_take_write(&m).is_ok() {
        // It was only a short fault. Something else can still be wrong with it.
        forget_refusal(pool);
        require(find(&j, pool)?.is_some(), CHANGED)?;
    }
    reviewed(&s, pool, disk, connected)?;
    drop(s);
    ask(&j, pool, disk, connected)?;
    switch_off(pool, &layout, &m);
    drop(lease);
    super::readiness::refresh_soon(mount);
    // The page shows the pool as it is then.
    let end = Instant::now() + Duration::from_secs(120);
    while !absence::incident(&j, pool)?.is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

/// Looks until there is an answer, as long as a check can be what hides it.
fn once_shown<T>(
    end: Instant,
    reading: impl Fn() -> bool,
    mut look: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    loop {
        // Asked first: the check can end between the two.
        let reading = reading();
        match look() {
            Ok(Some(found)) => return Ok(found),
            Err(e) if !reading => return Err(e),
            _ => {}
        }
        require(reading, CHANGED)?;
        require(Instant::now() < end, CHECKING)?;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Ends a running check of these homes. It can't pass with this disk, and
/// would keep the pool busy for hours.
fn end_check(pool: &str, homes: &BTreeSet<String>, end: Instant) -> Result<super::PoolLease> {
    let _ending = pool_check::Ending::begin(pool);
    loop {
        match super::acquire_pool_lease(pool, silent_disk::OWNER) {
            Ok(lease) => return Ok(lease),
            Err(_) if super::pool_reading(pool) => require(Instant::now() < end, CHECKING)?,
            Err(_) => {
                return Err(invalid(
                    "The pool is busy with another check or change. Try again when that has finished.",
                ));
            }
        }
        for home in homes {
            let root = activation::path(pool, home);
            // Fails if this home isn't read at the moment.
            let _ = limited(&["btrfs", "scrub", "cancel", &root]);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Saves a change to every disk of a home that is closed for people.
fn save_once(root: &str) -> Result<()> {
    let closed = activation::option(root, "ro")?;
    if closed {
        // Not possible before the check has put back the last saves of a power cut.
        command("mount", &["-o", "remount,rw", root]).map_err(|e| {
            tracing::warn!(root, %e, "a closed folder can't take a save");
            invalid("Check the files first, then try again.")
        })?;
    }
    let saved = commit(root);
    if closed {
        command("mount", &["-o", "remount,ro", root])?;
    }
    saved
}

/// Setting the label again writes a new state of the file system to all of its
/// disks, also if nothing else has changed.
pub(super) fn commit(root: &str) -> Result<()> {
    let label = command("btrfs", &["filesystem", "label", root])?;
    let label = label.strip_suffix('\n').unwrap_or(&label);
    command("btrfs", &["filesystem", "label", root, label]).map(drop)
}

/// Hands the disk to the loss watcher and waits until its loss is on record.
fn ask(j: &Journal, pool: &str, disk: &str, connected: &str) -> Result<()> {
    {
        let mut asked = asked_now();
        require(asked.is_none(), "Another disk is just leaving. Try again.")?;
        *asked = Some(Asked {
            pool: pool.to_owned(),
            disk: disk.to_owned(),
            seq: connected.to_owned(),
            step: Step::Waits,
        });
    }
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let recorded = absence::incident(j, pool).is_ok_and(|lost| lost.contains(disk));
        // Nothing may be noted between this look and the end.
        let mut asked = asked_now();
        let step = asked.as_ref().map_or(Step::Refused, |a| a.step);
        let late = |s| start.elapsed() > Duration::from_secs(s);
        let done = match step {
            Step::Leaves if recorded => Ok(()),
            Step::Leaves if !late(300) => continue,
            Step::Leaves => Err(unavailable("the loss of the disk is not on record yet")),
            Step::Waits if !late(60) => continue,
            Step::Waits | Step::Refused => Err(invalid(CHANGED)),
        };
        *asked = None;
        return done;
    }
}

/// The disk of this pool that the owner decided to go on without.
pub(super) fn asked(pool: &str) -> Option<String> {
    let asked = asked_now();
    let asked = asked.as_ref()?;
    (asked.pool == pool && asked.step == Step::Waits).then(|| asked.disk.clone())
}

pub(super) fn refuse(pool: &str) {
    if let Some(asked) = asked_now().as_mut().filter(|a| a.pool == pool) {
        asked.step = Step::Refused;
    }
}

/// Remembers that this disk leaves. From here on it counts as lost, also if the
/// server stops before that is on record.
pub(super) fn note(j: &Journal, pool: &str, disk: &str) -> Result<()> {
    let mut now = asked_now();
    let asked = now.as_mut().filter(|a| a.pool == pool && a.disk == disk);
    let asked = asked.filter(|a| a.step == Step::Waits);
    let asked = asked.ok_or_else(|| invalid(CHANGED))?;
    asked.step = Step::Refused;
    let (layout, m) = find(j, pool)?.ok_or_else(|| invalid(OTHERS))?;
    require(
        m.records_guid == disk && seq(&m).as_ref() == Some(&asked.seq),
        CHANGED,
    )?;
    let mut all = on_record(j, pool)?;
    all.insert(disk.to_owned(), homes(&layout, disk));
    j.replace(&path(pool), &all)?;
    asked.step = Step::Leaves;
    drop(now);
    super::pause("before-disk-switch");
    Ok(())
}

/// A failed read says nothing about which homes have complete copies.
pub(super) fn unreadable(j: &Journal, pool: &str, disk: &str) -> Result<()> {
    let mut all = on_record(j, pool)?;
    all.entry(disk.to_owned()).or_default();
    j.replace(&path(pool), &all)
}

/// The errors of a disk that has left keep no home closed: its check could not
/// start without the disk, and the other copies are known to be complete.
pub(super) fn settle(j: &Journal, pool: &str) -> Result<()> {
    let lost = absence::incident(j, pool)?;
    if lost.is_empty() {
        return Ok(());
    }
    let left = on_record(j, pool)?;
    let Some(layout) = absence::known_layout(j, pool)? else {
        return Ok(());
    };
    for (disk, homes) in left.iter().filter(|(disk, _)| lost.contains(*disk)) {
        for a in mirrors(&layout, disk).filter(|a| homes.contains(&a.fs_uuid)) {
            let area = &a.fs_uuid;
            if !damage::reported(j, pool)?.contains_key(area)
                || !damage::only_disk_errors(j, pool, area)?
            {
                continue;
            }
            let own = a.devices.get(disk).map_or(0, |d| d.devid);
            let devices = a.devices.values().map(|d| d.devid).collect();
            // Only an open home shows its errors.
            if mounted(&activation::path(pool, area), area, 5)?
                && !recent::rest_clean(area, own, &devices).unwrap_or(false)
            {
                tracing::warn!(
                    pool,
                    area,
                    "another copy has errors too, so it stays closed"
                );
                continue;
            }
            damage::clear(j, pool, area)?;
            pool_check::passed(j, pool, area)?;
        }
    }
    Ok(())
}

/// The copies on a disk that left can't be read any more after this, so that
/// nobody gets an old one.
fn switch_off(pool: &str, layout: &Layout, m: &Member) {
    let disk = &m.records_guid;
    for a in layout.areas.iter().filter(|a| a.legs.contains(disk)) {
        // The folder closes in a moment anyway.
        match fail(&activation::lv_path(pool, m, &a.fs_uuid)) {
            Ok(()) => {
                tracing::warn!(pool, area = %a.fs_uuid, disk, "copies on a failing disk switched off");
            }
            Err(e) => {
                tracing::warn!(pool, area = %a.fs_uuid, disk, %e, "a failing disk is still read");
            }
        }
    }
}

/// Lets every request to this volume fail. The file system above stays open.
fn fail(dev: &str) -> Result<()> {
    let Some(name) = absence::mapping(dev)? else {
        return Ok(());
    };
    let sectors = command("blockdev", &["--getsz", dev])?;
    let table = format!("0 {} error", sectors.trim());
    limited(&["dmsetup", "load", &name, "--table", &table])?;
    // Waiting for the file system would wait for the disk. If requests don't
    // end in time, the kernel goes on with the old table.
    let paused = limited(&["dmsetup", "suspend", "--nolockfs", "--noflush", &name]);
    if let Err(e) = paused {
        let dm = std::fs::canonicalize(dev).map_err(unavailable)?;
        let state = Path::new("/sys/block").join(dm.file_name().unwrap_or_default());
        if std::fs::read_to_string(state.join("dm/suspended")).is_ok_and(|s| s.trim() == "0") {
            let _ = command("dmsetup", &["clear", &name]);
            return Err(e);
        }
    }
    limited(&["dmsetup", "resume", "--noflush", "--nolockfs", &name]).map(drop)
}

/// A failing disk can keep these programs waiting for minutes.
fn limited(args: &[&str]) -> Result<String> {
    let mut all = vec!["-s", "KILL", "10"];
    all.extend(args);
    command("timeout", &all)
}

#[cfg(test)]
mod tests {
    use super::{CHANGED, CHECKING, Leaving, once_shown};
    use crate::storage::smart_pools::preparing_disks;
    use std::time::{Duration, Instant};

    #[test]
    fn a_starting_check_is_waited_for() {
        let soon = Instant::now() + Duration::from_secs(60);
        let mut looks = 0;
        let shown = once_shown(
            soon,
            || true,
            || {
                looks += 1;
                Ok((looks == 3).then_some(looks))
            },
        );
        assert_eq!(shown.unwrap(), 3);
        let hidden = |end, reading| {
            once_shown::<()>(end, || reading, || Ok(None))
                .unwrap_err()
                .1
        };
        assert_eq!(hidden(soon, false), CHANGED);
        assert_eq!(hidden(Instant::now(), true), CHECKING);
    }

    #[test]
    fn only_the_pool_that_a_disk_leaves_is_busy() {
        let leaving = Leaving::begin("leaving-a", "disk").unwrap();
        assert!(preparing_disks("leaving-a"));
        assert!(!preparing_disks("leaving-b"));
        assert!(Leaving::begin("leaving-a", "other").is_err());
        drop(leaving);
        assert!(!preparing_disks("leaving-a"));
    }
}
