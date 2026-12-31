//! Evacuation and replace operate only on enrolled PVs. A replacement
//! target is a previously enrolled spare, never a caller-provided path.
use super::jobs::{Job, Observation, Provider, Step};
use super::linux::{area_path, command, lvm_on, member, mounted};
use super::{
    Area, Layout, RecordDisk, Result, Revision, Store, activation, health, invalid, placement,
    provision, require, unavailable,
};
use enzimos_server_protocol::{SmartArea, SmartOperation, SmartOperation::*, SmartPreset};
use serde_json::Value;
use std::collections::BTreeSet;

/// Only a freshly reviewed repair can borrow open mounts. The durable job
/// retains its fence steps so a restarted worker uses the closed path.
static OPEN: std::sync::Mutex<std::collections::BTreeMap<String, Borrowed>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

struct Borrowed {
    base: Revision,
    steps: Vec<Step>,
    _mounts: Vec<std::fs::File>,
}

pub(super) struct Live {
    pool: String,
}

impl Drop for Live {
    fn drop(&mut self) {
        OPEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.pool);
    }
}

pub(super) fn live(j: &Job) -> bool {
    j.native_replacement()
        && OPEN.lock().is_ok_and(|open| {
            open.get(&j.pool)
                .is_some_and(|b| j.base.as_ref() == Some(&b.base) && b.steps == j.steps)
        })
}

pub(super) fn may_stay_open(layout: &Layout, source: &str) -> bool {
    layout.retired.iter().any(|m| m.records_guid == source)
        && layout
            .areas
            .iter()
            .filter(|a| {
                a.legs.iter().any(|m| m == source) && !stays_closed(layout, source, &a.fs_uuid)
            })
            .all(|a| {
                a.preset == SmartPreset::Safe
                    && !a.striped()
                    && a.legs.iter().filter(|m| layout.lost(m)).count() == 1
                    && layout.caches(&a.fs_uuid).next().is_none()
                    && layout.writer_epoch_for(&a.fs_uuid).is_some()
            })
}

pub(super) fn borrow_mounts(s: &Store, pool: &str, steps: &[Step]) -> Result<Live> {
    use super::writers::cohort::Cohort;
    let layout = s.verified_layout(pool)?;
    let base = s
        .history(pool)?
        .tip()
        .cloned()
        .ok_or_else(|| invalid("missing pool head"))?;
    let mut mounts = Vec::new();
    for step in steps {
        let Step::Reconfigure {
            area: id,
            source,
            target: Some(target),
        } = step
        else {
            continue;
        };
        let a = layout
            .areas
            .iter()
            .find(|a| a.fs_uuid == *id)
            .ok_or_else(|| invalid("unknown area"))?;
        let writer = Cohort::lookup_home(pool, id).ok_or_else(|| invalid("no open writer"))?;
        require(
            may_stay_open(&layout, source)
                && a.preset == SmartPreset::Safe
                && a.legs.contains(source)
                && writer.head()? == base
                && writer.recorded_in(&layout)
                && writer.admitting()
                && !writer.hosts_workloads(),
            "replacement needs the closed path",
        )?;
        let m = layout
            .members
            .iter()
            .find(|m| m.records_guid == *target)
            .ok_or_else(|| invalid("missing spare"))?;
        super::crypto::verify_mapper(m)?;
        require(
            !std::path::Path::new(&activation::lv_path(pool, m, id))
                .try_exists()
                .map_err(unavailable)?,
            "target already allocated",
        )?;
        activation::home_writable(pool, &layout, id)?;
        let root = activation::path(pool, id);
        let pin = std::fs::File::open(&root).map_err(unavailable)?;
        let v = sound_survivor(pool, &layout, a, &root)?;
        let paths: Vec<_> = v.paths.iter().map(String::as_str).collect();
        require(
            super::readiness::verify_mount_backing_device_in_set(&root, &paths)?,
            "unexpected surviving mount",
        )?;
        mounts.push(pin);
    }
    require(!mounts.is_empty(), "no open mirrors")?;
    let mut open = OPEN.lock().map_err(unavailable)?;
    require(!open.contains_key(pool), "already replacing")?;
    open.insert(
        pool.into(),
        Borrowed {
            base,
            steps: steps.to_vec(),
            _mounts: mounts,
        },
    );
    Ok(Live { pool: pool.into() })
}

/// The mounted half of this mirror has everything and can be saved to.
fn sound_survivor(
    pool: &str,
    layout: &Layout,
    a: &Area,
    root: &str,
) -> Result<activation::VerifiedArea> {
    let v = activation::probe(pool, layout, a)?;
    require(
        v.bindings == a.devices && v.status.writable && replace_state(root)? == Replace::Idle,
        "surviving devices do not support saving",
    )?;
    super::linux::no_device_errors(root)?;
    require(
        v.paths.len() == 1 && mounted_members(pool, layout, a, root)?,
        "survivor map changed",
    )?;
    Ok(v)
}

// Queue only the jobs found during startup. A failed operation must not
// retry by itself indefinitely or replace a later decision by the owner.
static INTERRUPTED: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub(super) fn interrupted(j: &Job) {
    if j.native_replacement() {
        INTERRUPTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(j.pool.clone(), j.id.clone());
        activation::resume_later();
    }
}

/// How often the server starts a stopped replacement or a check again by itself.
/// Both can take hours, and a bad cable or disk stops them every time.
const TRIES: u32 = 4;
static TRIED: std::sync::Mutex<std::collections::BTreeMap<String, u32>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Counts another try, or none, and returns how many there were.
pub(super) fn tried(j: &Job, more: u32) -> u32 {
    let mut all = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    let count = all.entry(j.id.clone()).or_default();
    *count += more;
    *count
}

fn defer(pool: String, id: String) {
    INTERRUPTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(pool)
        .or_insert(id);
    activation::resume_later();
}

pub(super) fn resume_replacements(mount: &super::IntentMount) {
    let pending = std::mem::take(&mut *INTERRUPTED.lock().unwrap_or_else(|e| e.into_inner()));
    for (pool, id) in pending {
        let task = (mount.clone(), pool.clone(), id.clone());
        if std::thread::Builder::new()
            .name("disk-replacement".into())
            .spawn(move || resume_one(task.0, task.1, task.2))
            .is_err()
        {
            defer(pool, id);
        }
    }
}

fn resume_one(mount: super::IntentMount, pool: String, id: String) {
    if !crate::update::automation_ready() || super::pool_busy(&pool) {
        return defer(pool, id);
    }
    if id == AGAIN {
        return copy_again(mount, pool);
    }
    let waited = (waiting().get(&pool).filter(|j| j.id == id)).cloned();
    // Opening the store pauses the writers of all pools. A disk that is away
    // or hangs must not do that.
    if (waited.iter().flat_map(|j| &j.layout.members)).any(|m| !answers(m)) {
        return;
    }
    let Ok(mut s) = Store::open_wait(mount.clone(), std::time::Duration::from_secs(10)) else {
        return defer(pool, id);
    };
    if super::pool_busy(&pool) || s.check_pool_admitted(&pool).is_err() {
        return defer(pool, id);
    }
    let j = match s.pending_job(&pool) {
        Ok(Some(j)) if j.id == id && j.native_replacement() => j,
        Ok(_) => return,
        Err(_) => return defer(pool, id),
    };
    match (source_lost(&s, &j), waited) {
        (Err(_), _) => return defer(pool, id),
        (Ok(true), None) => {
            waiting().insert(pool.clone(), j);
            return defer(pool, id);
        }
        (Ok(true), Some(_)) => match s.take_source_back(&j) {
            Ok(true) => drop(waiting().remove(&pool)),
            Ok(false) => return tracing::warn!(pool, "the owner decides about the returned disk"),
            Err(e) => return tracing::warn!(pool, %e, "could not check the returned disk"),
        },
        // The owner decided meanwhile.
        (Ok(false), Some(_)) => {
            waiting().remove(&pool);
            return;
        }
        (Ok(false), None) => {}
    }
    match (
        s.stopped_action(&j),
        super::parity::rebuild::unsaved_in(&s.journal, &pool, &j.moving()),
    ) {
        (Ok("resume"), Ok(false)) => {}
        (Ok("adjudicate"), Ok(_)) => return decide_about_new_disk(mount, s, &j),
        (Err(_), _) | (_, Err(_)) => return defer(pool, id),
        _ => return,
    }
    let opens_first = s.end_to_open(&j).unwrap_or_else(|e| {
        tracing::info!(pool, %e, "going on with the disk replacement with the folders closed");
        // It may have ended all the same.
        matches!(s.pending_job(&pool), Ok(None))
    });
    if !opens_first && let Err(e) = s.resume_linux(&pool) {
        tracing::warn!(pool,%e,"could not finish the interrupted disk replacement");
    } else if let Err(e) = s.activate_at_start(&pool) {
        tracing::warn!(pool,%e,"could not reopen the repaired pool");
    }
    drop(s);
    super::readiness::refresh_soon(&mount);
}

/// Stands for the ID of a replacement that has yet to start again.
const AGAIN: &str = "again";

/// A replacement that ended only so that its folders could open. Kept until
/// the next one has begun.
#[derive(serde::Serialize, serde::Deserialize)]
struct CopyAgain {
    source: String,
    target: String,
}

fn again_path(pool: &str) -> String {
    format!("pools/{pool}/copy-again")
}

fn to_copy_again(s: &Store, pool: &str) -> Result<Option<CopyAgain>> {
    let path = again_path(pool);
    if !s.journal.exists(&path)? {
        return Ok(None);
    }
    s.journal.single(&path)
}

/// Between jobs the folders can open, but the replacement still needs
/// exclusive use of the app and VM storage on the same areas.
pub(super) fn held_for_copy(s: &Store, pool: &str, l: &Layout) -> Result<BTreeSet<String>> {
    let Some(copy) = to_copy_again(s, pool)? else {
        return Ok(BTreeSet::new());
    };
    if begun_again().get(pool).copied().unwrap_or(0) >= TRIES
        || !l.local.missing.is_empty()
        || !s.members_gone(pool)?.is_empty()
    {
        return Ok(BTreeSet::new());
    }
    Ok(l.areas
        .iter()
        .filter(|a| a.legs.contains(&copy.source))
        .map(|a| a.fs_uuid.clone())
        .collect())
}

/// Called whenever the pool opens.
pub(super) fn expect_copy(s: &Store, pool: &str) {
    if !matches!(to_copy_again(s, pool), Ok(None)) {
        defer(pool.to_owned(), AGAIN.into());
    }
}

/// Starts the replacement that [`Store::end_to_open`] ended, the way the owner
/// did, as soon as people can save again.
fn copy_again(mount: super::IntentMount, pool: String) {
    use std::time::{Duration, Instant};
    // How long the folders may take to open before the copy goes first.
    const PATIENCE: Duration = Duration::from_secs(20 * 60);
    let later = || defer(pool.clone(), AGAIN.into());
    let (since, next) = {
        let now = Instant::now();
        *again().entry(pool.clone()).or_insert((now, now))
    };
    if Instant::now() < next {
        return later();
    }
    let not_soon = || {
        again().insert(
            pool.clone(),
            (since, Instant::now() + Duration::from_secs(120)),
        );
        later();
    };
    let Ok(s) = Store::open_wait(mount.clone(), std::time::Duration::from_secs(10)) else {
        return later();
    };
    let wanted = || -> Result<Option<(serde_json::Value, bool)>> {
        let Some(CopyAgain { source, target }) = to_copy_again(&s, &pool)? else {
            return Ok(None);
        };
        let layout = s.verified_layout(&pool)?;
        let (Some(old), true) = (
            layout.retired.iter().find(|m| m.records_guid == source),
            s.pending_job(&pool)?.is_none()
                && member_in_use(&layout, &source)
                && !member_in_use(&layout, &target)
                && layout.members.iter().any(|m| m.records_guid == target),
        ) else {
            // It has begun, or the owner decided something else.
            (s.journal).replace(&again_path(&pool), &None::<CopyAgain>)?;
            return Ok(None);
        };
        require(
            layout.local.missing.is_empty() && s.members_gone(&pool)?.is_empty(),
            "a disk is missing",
        )?;
        let open = (layout.areas.iter())
            .filter(|a| a.legs.contains(&source))
            .all(|a| {
                super::writers::cohort::Cohort::lookup_home(&pool, &a.fs_uuid)
                    .is_some_and(|c| c.admitting())
            });
        let params = serde_json::json!({
            "pool": pool, "member": source, "target": target, "confirm": old.disk.serial,
        });
        // A new writer cannot start while the job holds the pool. Let
        // the other areas open for their apps and VMs first.
        let ready = open && super::workloads::ready_beside(&s, &pool, &layout, &source)?;
        Ok(Some((params, ready)))
    };
    let (params, open) = match wanted() {
        Ok(Some(found)) => found,
        Ok(None) => {
            again().remove(&pool);
            return;
        }
        Err(_) => return not_soon(),
    };
    drop(s);
    if !open && since.elapsed() < PATIENCE {
        return later();
    }
    let state = crate::storage::state::StateFiles::system();
    let change = super::backend::Operation::new("smart-pool-disk-replace", &mount, &state);
    // A refusal before a job exists has no job retry count. Keep the
    // request on disk for the next start even when this start is spent.
    let attempt = {
        let mut counts = begun_again();
        let count = counts.entry(pool.clone()).or_default();
        if *count >= TRIES {
            return;
        }
        *count += 1;
        *count
    };
    match change.run_now(&params) {
        Ok(_) => {
            begun_again().remove(&pool);
            later();
        }
        Err(e) => {
            tracing::warn!(pool, %e, "the disk replacement did not start again or stopped");
            if attempt < TRIES {
                not_soon();
            }
        }
    }
}

/// When each pool began to wait for its copy, and when to look again.
type Times = (std::time::Instant, std::time::Instant);
fn again() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, Times>> {
    static WAITS: std::sync::Mutex<std::collections::BTreeMap<String, Times>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    WAITS.lock().unwrap_or_else(|e| e.into_inner())
}

/// How often a copy was started again. Each time it is a new job, so [`TRIED`]
/// begins anew.
fn begun_again() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, u32>> {
    static BEGUN: std::sync::Mutex<std::collections::BTreeMap<String, u32>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    BEGUN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Replacements that wait for the disk they copy from. Each is looked at again
/// only once one of the lost disks comes or goes, or the pool is opened anew.
fn waiting() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, Job>> {
    static WAITING: std::sync::Mutex<std::collections::BTreeMap<String, Job>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn disks_changed(pool: &str) {
    again().remove(pool);
    let id = waiting().get(pool).map(|j| j.id.clone());
    if let Some(id) = id {
        defer(pool.to_owned(), id);
    }
}

fn answers(m: &super::Member) -> bool {
    use super::media::{AWAKE, RecordDisk};
    super::absence::attached(m) && RecordDisk::in_time(m.clone(), Some(AWAKE), false, false).is_ok()
}

/// Whether the disk that is copied from is on record as lost.
fn source_lost(s: &Store, j: &Job) -> Result<bool> {
    let mut lost = super::absence::incident(&s.journal, &j.pool)?;
    lost.extend(s.members_gone(&j.pool)?);
    Ok(j.lost_source(lost.iter().map(String::as_str)))
}

/// Does what the owner could choose on the page when only the new disk went
/// missing: goes on without it once it stays away, and with it once it is back.
/// The review and the check of the disks that are left are the same. If they
/// find a problem, the owner decides.
fn decide_about_new_disk(mount: super::IntentMount, s: Store, j: &Job) {
    let later = || defer(j.pool.clone(), j.id.clone());
    let tried_before = tried(j, 0);
    if tried_before >= TRIES {
        return;
    }
    let only_it = || -> Result<Option<BTreeSet<String>>> {
        let gone = s.members_gone(&j.pool)?;
        let mut lost = super::absence::incident(&s.journal, &j.pool)?;
        lost.extend(super::absence::stopped_meanwhile(&s.journal, &j.pool)?);
        lost.extend(gone.iter().cloned());
        Ok(j.lost_target(lost.iter().map(String::as_str))
            .then_some(gone))
    };
    let gone = match only_it() {
        Ok(Some(gone)) => gone,
        Ok(None) => return,
        Err(_) => return later(),
    };
    if !gone.is_empty() && !super::absence::waited(&j.pool, &gone) {
        return later();
    }
    let found = super::backend::decision_inventory(&s, &j.pool);
    drop(s);
    let choice = match found {
        Ok(found) if matches!(found["waiting"]["for"].as_str(), Some("pause" | "return")) => {
            return later();
        }
        Ok(found) if !found["waiting"].is_null() => return,
        Ok(found) if found["offlineReady"] == true && leaves_out_at_most(&found, &gone) => {
            found["review"].clone()
        }
        _ => return later(),
    };
    let state = crate::storage::state::StateFiles::system();
    let change = super::backend::Operation::new("smart-pool-adjudicate", &mount, &state);
    match change.run_now(&choice) {
        Ok(_) => {
            tracing::warn!(
                pool = j.pool,
                ?gone,
                "the pool goes on after the new disk was lost"
            );
            later();
        }
        Err(e) if e.1 == super::go_back::UNSOUND => {
            tracing::warn!(pool = j.pool, %e, "the owner decides about the new disk");
        }
        Err(e) => {
            // The disk can come back or leave again during the check.
            tracing::warn!(pool = j.pool, %e, "looking at the new disk again");
            if e.0 != "storage-state-unavailable" && tried(j, 0) == tried_before {
                tried(j, 1);
            }
            super::absence::pause_again(&j.pool);
            return later();
        }
    }
    super::readiness::refresh_soon(&mount);
}

/// Another disk can go missing after the first look.
fn leaves_out_at_most(found: &serde_json::Value, gone: &BTreeSet<String>) -> bool {
    let kept = found["review"]["keep"].as_array();
    let members = found["expected"].as_array();
    let (Some(kept), Some(members)) = (kept, members) else {
        return false;
    };
    members.iter().all(|m| {
        let id = &m["expected"]["records_guid"];
        kept.contains(id) || id.as_str().is_some_and(|id| gone.contains(id))
    })
}

#[test]
fn only_the_disk_that_was_missing_is_left_out() {
    let member = |id| serde_json::json!({"expected": {"records_guid": id}});
    let found = |kept: &[&str]| {
        serde_json::json!({
            "review": {"keep": kept},
            "expected": [member("old"), member("other"), member("new")],
        })
    };
    let gone = BTreeSet::from(["new".to_owned()]);
    assert!(leaves_out_at_most(&found(&["old", "other"]), &gone));
    assert!(leaves_out_at_most(&found(&["old", "other", "new"]), &gone));
    assert!(!leaves_out_at_most(&found(&["old"]), &gone));
}

/// Estimate the copy and subsequent scrub. Prefer measured sequential rates.
/// For uncalibrated disks use conservative rates for the actual media class.
pub(super) fn estimate(pool: &str, l: &Layout, source: &str, target: &str) -> Option<u64> {
    let speeds = super::store::get_cached_disk_perf(pool);
    let rate = |guid: &str| {
        if let Some(p) = speeds.get(guid) {
            return p.seq_read_mb_s.min(p.seq_write_mb_s).max(1);
        }
        let solid = l
            .members
            .iter()
            .find(|m| m.records_guid == guid)
            .and_then(|m| std::fs::canonicalize(&m.disk.by_id).ok())
            .and_then(|p| {
                std::fs::read_to_string(
                    std::path::Path::new("/sys/block")
                        .join(p.file_name()?)
                        .join("queue/rotational"),
                )
                .ok()
            })
            .is_some_and(|s| s.trim() == "0");
        if solid { 250 } else { 80 }
    };
    let mut seconds = 0u64;
    for a in l
        .areas
        .iter()
        .filter(|a| a.devices.contains_key(source) && !stays_closed(l, source, &a.fs_uuid))
    {
        let root = activation::path(pool, &a.fs_uuid);
        let used =
            super::telemetry::add_usage(Some(0), mounted(&root, &a.fs_uuid, 5).ok()?, &root)?;
        let speed = a
            .legs
            .iter()
            .filter(|id| l.members.iter().any(|m| m.records_guid == **id))
            .map(|id| rate(id))
            .fold(rate(target), u64::min);
        seconds = seconds.saturating_add(
            used.saturating_mul(2)
                .div_ceil(speed.saturating_mul(1_000_000)),
        );
    }
    Some(seconds.div_ceil(60).max(1))
}

/// An empty disk of the pool that can take the place of another one.
pub(super) fn spare<'a>(l: &'a Layout, source: &str, target: &Value) -> Result<&'a super::Member> {
    let m = (l.members.iter())
        .find(|m| *target == m.records_guid)
        .ok_or_else(|| invalid("enroll a spare first"))?;
    require(
        m.records_guid != source && !member_in_use(l, &m.records_guid),
        "target is not a spare",
    )?;
    Ok(m)
}

pub(super) fn plan(l: &Layout, p: &Value, kind: &str) -> Result<(SmartOperation, Vec<Step>)> {
    let source = p["member"]
        .as_str()
        .ok_or_else(|| invalid("missing source"))?;
    let old = l
        .members
        .iter()
        .chain(&l.retired)
        .find(|m| m.records_guid == source)
        .ok_or_else(|| invalid("unknown disk"))?;
    require(
        p["confirm"] == old.disk.serial && !old.disk.serial.is_empty(),
        "type the source serial",
    )?;
    let retired = l.retired.contains(old);
    let op = match kind {
        "smart-pool-disk-remove" if !retired => SmartPoolDiskRemove,
        "smart-pool-disk-replace" => SmartPoolDiskReplace,
        _ => return Err(invalid("unexpected membership transition")),
    };
    require(
        retired || l.members.len() > 1,
        "cannot remove the last disk",
    )?;
    let target = if op == SmartPoolDiskRemove {
        None
    } else {
        let m = if retired {
            l.members.iter().find(|m| p["target"] == m.records_guid)
        } else {
            Some(spare(l, source, &p["target"])?)
        };
        let m = m
            .filter(|m| m.records_guid != source)
            .ok_or_else(|| invalid("enroll a spare first"))?;
        Some(m.records_guid.clone())
    };
    require(
        retired || !l.parity_sets.iter().any(|set| set.has_member(source)),
        "This disk holds part of a Parity folder, so it can't be taken out of the pool",
    )?;
    require(
        !l.fast_mirrors
            .iter()
            .filter(|fm| !stays_closed(l, source, &fm.fs_uuid))
            .any(|fm| fm.ssd_side.contains(source) || fm.hdd_side.contains(source)),
        "disk participates in a Fast mirror; replace the Fast mirror side first",
    )?;
    require(
        !l.cache_attachments
            .iter()
            .any(|ca| ca.cache_members.contains(source)),
        "disk participates in an SSD cache attachment; detach or replace the cache first",
    )?;
    if target.is_none() {
        require(
            !l.areas.iter().any(|a| {
                matches!(
                    &a.policy,
                    Some(pol) if matches!(&pol.scope, super::policy::DiskScope::Exact { members } if members.contains(source))
                )
            }),
            "disk is pinned by an Exact folder policy; update that folder's disks first",
        )?;
    }
    let mut steps = Vec::new();
    for a in l
        .areas
        .iter()
        .filter(|a| a.devices.contains_key(source) && !stays_closed(l, source, &a.fs_uuid))
    {
        let n = a.legs.len() - usize::from(target.is_none());
        health::area_profiles(a, n)?;
        require(
            target.as_ref().is_none_or(|t| !a.devices.contains_key(t)),
            "target already holds a copy",
        )?;
        require(
            !retired || a.preset != SmartPreset::Fast,
            "lost Fast data cannot be rebuilt",
        )?;
        let missing = a
            .legs
            .iter()
            .filter(|id| l.retired.iter().any(|m| &m.records_guid == *id))
            .count();
        require(
            missing == 0
                || (retired
                    && (missing == 1 || (missing == 2 && a.preset == SmartPreset::SuperSafe))),
            "unsupported missing device map",
        )?;
        if missing == 2 {
            require(
                p["acceptSingleSurvivor"] == true,
                "confirm replacement from a single surviving copy",
            )?;
        }
        for f in l
            .folders
            .iter()
            .filter(|f| f.area == a.fs_uuid && f.retained_until.is_none())
        {
            steps.push(Step::Fence {
                folder: f.id.clone(),
            });
            steps.push(Step::UnmountFolder {
                folder: f.id.clone(),
            });
        }
        steps.push(Step::Reconfigure {
            area: a.fs_uuid.clone(),
            source: source.into(),
            target: target.clone(),
        });
        steps.push(Step::Scrub {
            area: a.fs_uuid.clone(),
        });
    }
    require(
        !steps.is_empty()
            || op == SmartPoolDiskRemove
            || !super::parity::rebuild::affected(l, source).is_empty(),
        "source has no live legs",
    )?;
    steps.push(Step::RetireMember {
        source: source.into(),
    });
    Ok((op, steps))
}
/// Whether a folder of this lost disk that is meant to have three copies has
/// only one left.
pub(super) fn single_survivor(l: &Layout, source: &String) -> bool {
    l.areas.iter().any(|a| {
        a.legs.contains(source)
            && !l.home_given_up(&a.fs_uuid)
            && (a.legs.iter())
                .filter(|id| l.retired.iter().any(|m| m.records_guid == **id))
                .count()
                == 2
    })
}
/// Whether the repair of this lost disk leaves a home as it is, because it lost
/// too many disks. The parts on its other disks are kept.
fn stays_closed(l: &Layout, source: &str, area: &str) -> bool {
    l.home_given_up(area) && l.retired.iter().any(|m| m.records_guid == source)
}
pub(super) fn fits(space: &placement::Space, mut legs: impl Iterator<Item = u64>) -> Result<()> {
    let need = legs.try_fold(0u64, |sum, n| {
        sum.checked_add(n.div_ceil(placement::EXTENT))
            .ok_or_else(|| invalid("size overflow"))
    })?;
    require(
        placement::available(space)? >= need,
        "aggregate replacement exceeds spare or recovery reserve",
    )
}

// Probe all affected filesystems even when no spare is present. A failed
// probe is not evidence that a larger disk would fix the problem.
pub(super) fn replacement_legs(pool: &str, l: &Layout, source: &str) -> Result<Vec<u64>> {
    let mut legs = Vec::new();
    for a in l
        .areas
        .iter()
        .filter(|a| a.legs.iter().any(|id| id == source))
        .filter(|a| !stays_closed(l, source, &a.fs_uuid))
    {
        let dir = activation::path(pool, &a.fs_uuid);
        require(mounted(&dir, &a.fs_uuid, 5)?, "relocation area offline")?;
        let v = activation::probe(pool, l, a)?;
        require(
            v.bindings == a.devices && v.status.readable,
            "relocation binding changed",
        )?;
        health::area_profiles(a, a.legs.len())?;
        let missing = a
            .legs
            .iter()
            .filter(|id| l.retired.iter().any(|m| m.records_guid == **id))
            .count();
        require(
            a.preset != SmartPreset::Fast
                && (missing == 1 || (missing == 2 && a.preset == SmartPreset::SuperSafe)),
            "unsupported survivor map",
        )?;
        legs.push(replacement_bytes(a, source)?);
    }
    legs.extend(parity_legs(l, source));
    require(!legs.is_empty(), "no verified replacement legs")?;
    Ok(legs)
}

fn parity_legs<'a>(l: &'a Layout, source: &'a str) -> impl Iterator<Item = u64> + 'a {
    super::parity::rebuild::affected(l, source)
        .into_iter()
        .flat_map(|set| super::parity::rebuild::slices(set, source))
        .map(|(_, bytes)| bytes)
}

/// Refuses a new disk without room for all parts of the old one. `half` is the
/// size of its Fast mirror half. Returns what the parts take together.
pub(super) fn capacity(
    pool: &str,
    l: &Layout,
    p: &Value,
    steps: &[Step],
    half: Option<u64>,
) -> Result<u64> {
    let mut legs: Vec<u64> = p["member"]
        .as_str()
        .into_iter()
        .flat_map(|source| parity_legs(l, source))
        .chain(half)
        .collect();
    let mut spare = l.members.iter().find(|m| p["target"] == m.records_guid);
    for step in steps {
        if let Step::Reconfigure {
            area,
            source,
            target,
        } = step
        {
            let a = l
                .areas
                .iter()
                .find(|a| &a.fs_uuid == area)
                .ok_or_else(|| invalid("unknown relocation area"))?;
            let dir = activation::path(pool, area);
            require(mounted(&dir, area, 5)?, "relocation area offline")?;
            if target.is_none() {
                command("btrfs", &["filesystem", "sync", &dir])?;
            }
            let v = activation::probe(pool, l, a)?;
            require(
                v.bindings == a.devices && v.status.readable,
                "relocation binding changed",
            )?;
            if let Some(t) = target {
                spare = Some(
                    l.members
                        .iter()
                        .find(|m| &m.records_guid == t)
                        .ok_or_else(|| invalid("missing spare"))?,
                );
                // Replace the entire device, including metadata and system allocation.
                legs.push(replacement_bytes(a, source)?);
            } else {
                require(v.status.writable, "cannot evacuate degraded area")?;
                health::evacuation(a, source, &v.tree)?;
                super::keep::require_room_to_move(&dir)?;
            }
        }
    }
    let total = legs.iter().sum();
    if let Some(m) = spare {
        let (_, free) = provision::report(pool, m)?;
        fits(
            &placement::Space {
                member: m.records_guid.clone(),
                disk_bytes: m.disk.size_bytes,
                free_extents: free,
                reserved_extents: 0,
            },
            legs.into_iter(),
        )?;
    }
    Ok(total)
}

#[test]
fn aggregate_includes_recovery_reserve() {
    let mut space = placement::Space {
        member: "deadbeef-0000-0000-0000-000000000001".into(),
        disk_bytes: 100 << 30,
        free_extents: 2048 + 511,
        reserved_extents: 0,
    };
    assert!(fits(&space, [1 << 30, 1 << 30].into_iter()).is_err());
    space.free_extents += 1;
    fits(&space, [1 << 30, 1 << 30].into_iter()).unwrap();
}

fn area<'a>(j: &'a Job, id: &str) -> Result<&'a Area> {
    j.layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == id)
        .ok_or_else(|| invalid("area not recorded"))
}
// A Safe mirror may have finished growing on its surviving disk. The
// replacement must have room for that size, even if the old disk did not.
fn replacement_bytes(a: &Area, source: &str) -> Result<u64> {
    let d = a
        .devices
        .get(source)
        .ok_or_else(|| invalid("missing source binding"))?;
    Ok(if a.preset == SmartPreset::Safe && a.legs.len() == 2 {
        a.devices.values().map(|d| d.bytes).max().unwrap_or(d.bytes)
    } else {
        d.bytes
    })
}

fn projected(a: &Area, source: &str, target: Option<&str>) -> Result<Area> {
    let mut next = a.clone();
    let mut d = next
        .devices
        .remove(source)
        .ok_or_else(|| invalid("missing source binding"))?;
    next.legs.retain(|id| id != source);
    if let Some(t) = target {
        d.bytes = replacement_bytes(a, source)?;
        next.legs.push(t.into());
        require(
            next.devices.insert(t.into(), d).is_none(),
            "target already present",
        )?;
    }
    // Publication and replay must project the same pinned membership.
    if let Some(pol) = &mut next.policy
        && let super::policy::DiskScope::Exact { members } = &mut pol.scope
        && members.remove(source)
        && let Some(t) = target
    {
        members.insert(t.into());
    }
    health::area_profiles(a, next.legs.len())?;
    Ok(next)
}
pub(super) fn signature(path: &str, fs: &str) -> Result<Option<activation::Super>> {
    if command("wipefs", &["--noheadings", "--output", "TYPE", path])?
        .trim()
        .is_empty()
    {
        return Ok(None);
    }
    activation::read_super(
        &command("btrfs", &["inspect-internal", "dump-super", path])?,
        fs,
    )
    .map(Some)
}
fn present(path: &str, fs: &str, devid: u64) -> Result<Option<activation::Super>> {
    let found = signature(path, fs)?;
    require(
        found.as_ref().is_none_or(|s| s.devid == devid),
        "wrong btrfs devid",
    )?;
    Ok(found)
}
/// The volume this job recorded as its replacement target.
enum Target {
    Blank,
    /// btrfs gives the target device ID 0 until the copy ends.
    Copying,
    Done(activation::Super),
}
fn target_state(j: &Job, id: &str, target: &str, devid: u64) -> Result<Target> {
    let lv = activation::lv_path(&j.pool, member(j, target)?, id);
    if !std::path::Path::new(&lv)
        .try_exists()
        .map_err(unavailable)?
    {
        return Ok(Target::Blank);
    }
    Ok(match signature(&lv, id)? {
        None => Target::Blank,
        Some(s) if s.devid == 0 => Target::Copying,
        Some(s) => {
            require(s.devid == devid, "wrong btrfs devid")?;
            Target::Done(s)
        }
    })
}
/// Whether every copy that was already finished is as old as this disk.
pub(super) fn copies_match(j: &Job, disk: &str) -> Result<bool> {
    for step in &j.steps {
        let Step::Reconfigure {
            area: id,
            source,
            target: Some(target),
        } = step
        else {
            continue;
        };
        let Some(a) = j.layout.areas.iter().find(|a| a.fs_uuid == *id) else {
            continue;
        };
        if a.legs.iter().any(|leg| leg == disk)
            && let Target::Done(copy) = target_state(j, id, target, a.devices[source].devid)?
        {
            let own = activation::lv_path(&j.pool, member(j, disk)?, id);
            if super::absence::commit_of(&own, a, disk)?[0] != copy.generation {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
/// btrfs clears the signature of the replaced device just before it commits
/// the switch. A power cut between the two leaves the old device complete but
/// unrecognised, so put the signature back. Only the recorded device with an
/// otherwise intact superblock qualifies.
pub(super) fn restore_signature(
    path: &str,
    fs: &str,
    recorded: &super::records::Device,
) -> Result<bool> {
    use std::os::unix::fs::FileExt;
    if !lacks_only_signature(path, fs, recorded)? {
        return Ok(false);
    }
    let disk = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(unavailable)?;
    let mut block = [0u8; 4096];
    disk.read_exact_at(&mut block, SUPER).map_err(unavailable)?;
    block[MAGIC].copy_from_slice(SIGNATURE);
    if !sound(&block) {
        return Ok(false);
    }
    disk.write_all_at(SIGNATURE, SUPER + MAGIC.start as u64)
        .and_then(|_| disk.sync_all())
        .map_err(unavailable)?;
    Ok(true)
}
/// Whether the checksum of this superblock is right. The filesystems of the
/// pools use crc32c, which is type 0.
fn sound(block: &[u8; 4096]) -> bool {
    block[0xc4..0xc6] == [0; 2]
        && block[..4] == super::checksums::crc32c(&block[0x20..]).to_le_bytes()
}
const SIGNATURE: &[u8; 8] = b"_BHRfS_M";
const SUPER: u64 = 64 << 10;
const MAGIC: std::ops::Range<usize> = 0x40..0x48;
pub(super) fn lacks_only_signature(
    path: &str,
    fs: &str,
    recorded: &super::records::Device,
) -> Result<bool> {
    use std::os::unix::fs::FileExt;
    const DEVICE: usize = 0xc9;
    let disk = std::fs::File::open(path).map_err(unavailable)?;
    let mut head = [0u8; 0x200];
    disk.read_exact_at(&mut head, SUPER).map_err(unavailable)?;
    let hex = |from: usize| -> String {
        head[from..from + 16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    Ok(head[MAGIC] == [0; 8]
        && hex(0x20) == fs.replace('-', "")
        && head[DEVICE..DEVICE + 8] == recorded.devid.to_le_bytes()
        && hex(DEVICE + 0x42) == recorded.uuid.replace('-', ""))
}

#[derive(Debug, PartialEq, Eq)]
enum Replace {
    Idle,
    Running,
    /// Recorded in the filesystem, but btrfs is not copying.
    Suspended,
}
fn replace_status(text: &str) -> Replace {
    let text = text.trim();
    if text.contains("suspended on") {
        Replace::Suspended
    } else if text.contains("% done") {
        Replace::Running
    } else {
        Replace::Idle
    }
}
fn replace_state(root: &str) -> Result<Replace> {
    Ok(replace_status(&command(
        "btrfs",
        &["replace", "status", "-1", root],
    )?))
}
/// Cancels a replace that btrfs still has on record, without its target.
pub(super) fn forget_replace(legs: &activation::VerifiedArea, root: &str) -> Result<()> {
    legs.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", root)?;
    settle_replace(root)?;
    command("umount", &[root])?;
    Ok(())
}
/// Takes back all that a replacement did, if none of its copies was finished.
/// The disk that is left must be complete without the new one.
fn discard_copy(j: &Job, target: &str) -> Result<()> {
    let moving = j.moving();
    let areas = || {
        j.layout
            .areas
            .iter()
            .filter(|a| moving.contains(&a.fs_uuid))
    };
    let new = member(j, target)?;
    let source = j.replaced_by().ok_or_else(|| invalid("no source"))?.0;
    let state = |a: &Area| target_state(j, &a.fs_uuid, target, a.devices[source].devid);
    mount_maps(j, false)?;
    for a in areas() {
        require(!matches!(state(a)?, Target::Done(_)), "a copy was finished")?;
    }
    for a in areas() {
        let root = area_path(j, &a.fs_uuid)?;
        let legs = activation::probe(&j.pool, &j.layout, a)?;
        // The source is lost, so this is mounted read-only, and btrfs cancels
        // nothing there.
        command("umount", &[&root])?;
        if matches!(state(a)?, Target::Copying) {
            drop_copy(j, &a.fs_uuid, target, a.devices[source].devid, &legs, &root)?;
        }
        legs.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &root)?;
        settle_replace(&root)?;
        sound_survivor(&j.pool, &j.layout, a, &root)?;
        command("btrfs", &["filesystem", "sync", &root])?;
        require(matches!(state(a)?, Target::Blank), "a copy was finished")?;
    }
    for a in areas() {
        command("umount", &[&area_path(j, &a.fs_uuid)?])?;
        let lv = activation::lv_path(&j.pool, new, &a.fs_uuid);
        if std::path::Path::new(&lv)
            .try_exists()
            .map_err(unavailable)?
        {
            super::linux::mutate_pv(new, "lvremove", &["-qy", &lv])?;
        }
    }
    Ok(())
}
/// Discards an unfinished copy. btrfs would carry on with it as soon as it
/// sees the target, from a position that can be ahead of what was copied.
fn drop_copy(
    j: &Job,
    id: &str,
    target: &str,
    devid: u64,
    legs: &activation::VerifiedArea,
    root: &str,
) -> Result<()> {
    let lv = activation::lv_path(&j.pool, member(j, target)?, id);
    command("udevadm", &["settle", "--timeout=15"])?;
    command("btrfs", &["device", "scan", &lv])?;
    command("btrfs", &["device", "scan", "--forget", &lv])?;
    forget_replace(legs, root)?;
    require(
        matches!(target_state(j, id, target, devid)?, Target::Copying),
        "replacement target changed",
    )?;
    command("wipefs", &["--all", &lv])?;
    Ok(())
}
/// A writable mount makes btrfs carry on with an interrupted replace by
/// itself. The position it kept can be ahead of what was copied, so the copy
/// has to start again while the source is still complete.
fn settle_replace(root: &str) -> Result<()> {
    for _ in 0..30 {
        if replace_state(root)? == Replace::Idle {
            return Ok(());
        }
        let cancelled = command("btrfs", &["replace", "cancel", root]);
        // It may have finished in the meantime.
        if replace_state(root)? == Replace::Idle {
            return Ok(());
        }
        // btrfs also reports success when it cancelled nothing.
        cancelled?;
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Err(unavailable("btrfs did not cancel the unfinished copy"))
}
#[test]
fn replace_status_tells_a_running_copy_from_one_that_stopped() {
    for (text, want) in [
        ("Never started\n", Replace::Idle),
        (
            "33.1% done, 0 write errs, 0 uncorr. read errs\n",
            Replace::Running,
        ),
        (
            "Started on 1.Jan 10:00:00, suspended on 1.Jan 10:00:09 at 33.1%, 0 write errs, 0 uncorr. read errs\n",
            Replace::Suspended,
        ),
        (
            "Started on 1.Jan 10:00:00, finished on 1.Jan 10:01:09, 0 write errs, 0 uncorr. read errs\n",
            Replace::Idle,
        ),
    ] {
        assert_eq!(replace_status(text), want, "{text}");
    }
}
pub(super) fn matching(j: &Job, a: &Area, root: &str) -> Result<bool> {
    mounted_members(&j.pool, &j.layout, a, root)
}

fn mounted_members(pool: &str, layout: &Layout, a: &Area, root: &str) -> Result<bool> {
    let missing = retired_ids(layout, a);
    let mut want = BTreeSet::new();
    for id in &a.legs {
        if missing.contains(&a.devices[id].devid) {
            continue;
        }
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == id)
            .ok_or_else(|| invalid("member not enrolled"))?;
        let lv = activation::lv_path(pool, m, &a.fs_uuid);
        let d = &a.devices[id];
        want.insert((d.devid, std::fs::canonicalize(lv).map_err(unavailable)?));
    }
    let text = command("btrfs", &["filesystem", "show", "--raw", root])?;
    let mut got = BTreeSet::new();
    for line in text.lines() {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.first() == Some(&"devid") {
            let devid = cols
                .get(1)
                .ok_or_else(|| invalid("missing devid"))?
                .parse::<u64>()
                .map_err(invalid)?;
            // btrfs-progs prints missing legs without a usable path.
            // Verify their exact IDs against the kernel below.
            if missing.contains(&devid) {
                continue;
            }
            require(
                cols.len() == 8 && cols[6] == "path",
                "incomplete btrfs membership",
            )?;
            require(
                got.insert((devid, std::fs::canonicalize(cols[7]).map_err(unavailable)?)),
                "duplicate btrfs membership",
            )?;
        }
    }
    if want != got {
        return Ok(false);
    }
    let mut actual = BTreeSet::new();
    for entry in
        std::fs::read_dir(format!("/sys/fs/btrfs/{}/devinfo", a.fs_uuid)).map_err(unavailable)?
    {
        let entry = entry.map_err(unavailable)?;
        let id = entry
            .file_name()
            .to_string_lossy()
            .parse::<u64>()
            .map_err(invalid)?;
        let absent = std::fs::read_to_string(entry.path().join("missing")).map_err(unavailable)?;
        require(matches!(absent.trim(), "0" | "1"), "unknown device state")?;
        if absent.trim() == "1" {
            actual.insert(id);
        }
    }
    Ok(actual == missing)
}
fn missing_ids(j: &Job, a: &Area) -> BTreeSet<u64> {
    retired_ids(&j.layout, a)
}
fn retired_ids(layout: &Layout, a: &Area) -> BTreeSet<u64> {
    a.legs
        .iter()
        .filter(|id| layout.retired.iter().any(|m| &m.records_guid == *id))
        .map(|id| a.devices[id].devid)
        .collect()
}
/// Check a bystander's surviving copies against the reviewed record. A
/// switch that already completed has the same devid on a different volume.
pub(super) fn check_survivors(j: &Job, layout: &Layout, lost: &str) -> Result<()> {
    for a in layout.areas.iter().filter(|a| a.devices.contains_key(lost)) {
        let map = survivor_map(j, a, lost, |target, devid| {
            target_state(j, &a.fs_uuid, target, devid)
        })?;
        let verified = activation::probe(&j.pool, layout, &map)?;
        require(
            verified.status.readable && verified.bindings == map.devices,
            "The remaining disks don't have a verified copy of every file.",
        )?;
    }
    Ok(())
}

fn survivor_map(
    j: &Job,
    a: &Area,
    lost: &str,
    observe: impl FnOnce(&str, u64) -> Result<Target>,
) -> Result<Area> {
    let mut map = a.clone();
    if let Some((source, target)) = j.replaced_by()
        && let Some(old) = a.devices.get(source)
        && let Target::Done(found) = observe(target, old.devid)?
    {
        map = projected(a, source, Some(target))?;
        map.devices
            .get_mut(target)
            .ok_or_else(|| invalid("missing target"))?
            .uuid = found.uuid;
    }
    require(
        map.preset != SmartPreset::Fast || !map.devices.contains_key(lost),
        "The replacement disk does not have a complete copy yet.",
    )?;
    Ok(map)
}

fn outcome(j: &Job, a: &Area, source: &str, target: Option<&str>) -> Result<Option<Area>> {
    let mut next = projected(a, source, target)?;
    let dir = area_path(j, &a.fs_uuid)?;
    if !mounted(&dir, &a.fs_uuid, 5)? {
        return Ok(None);
    }
    if let Some(t) = target {
        let d = next
            .devices
            .get_mut(t)
            .ok_or_else(|| invalid("no target"))?;
        let Target::Done(found) = target_state(j, &a.fs_uuid, t, d.devid)? else {
            return Ok(None);
        };
        d.uuid = found.uuid;
    }
    if !matching(j, &next, &dir)? {
        return Ok(None);
    }
    let verified = activation::probe(&j.pool, &j.layout, &next)?;
    require(verified.status.readable, "post-change area not readable")?;
    Ok(Some(next))
}
pub(super) fn scrub_paths(j: &Job, id: &str) -> Result<Vec<String>> {
    if let Some(Step::Reconfigure { source, target, .. }) = j
        .steps
        .iter()
        .find(|step| matches!(step,Step::Reconfigure{area,..} if area==id))
    {
        let a = area(j, id)?;
        let after = outcome(j, a, source, target.as_deref())?
            .ok_or_else(|| invalid("replacement changed before scrub"))?;
        let missing = missing_ids(j, &after);
        if !missing.is_empty() {
            return after
                .legs
                .iter()
                .filter(|m| !missing.contains(&after.devices[*m].devid))
                .map(|m| Ok(activation::lv_path(&j.pool, member(j, m)?, id)))
                .collect();
        }
    }
    if j.goes_back().is_some() {
        let a = area(j, id)?;
        if !missing_ids(j, a).is_empty() {
            return a
                .legs
                .iter()
                .filter(|m| !j.layout.lost(m))
                .map(|m| Ok(activation::lv_path(&j.pool, member(j, m)?, id)))
                .collect();
        }
    }
    Ok(vec![area_path(j, id)?])
}
/// A new disk takes over the device ID of the one it replaces.
pub(super) fn member_with(j: &Job, id: &str, devid: u64) -> Option<String> {
    let a = area(j, id).ok()?;
    let old = a.devices.iter().find(|(_, d)| d.devid == devid)?.0;
    let new = j.steps.iter().find_map(|step| match step {
        Step::Reconfigure {
            area,
            source,
            target,
        } if area == id && source == old => target.clone(),
        _ => None,
    });
    Some(new.unwrap_or_else(|| old.clone()))
}
pub(super) fn observe(j: &Job, step: &Step) -> Result<Observation> {
    match step {
        Step::KeepSource { .. } | Step::RetireMember { .. } => Ok(Observation::After),
        Step::Reconfigure {
            source,
            target,
            area: id,
        } => {
            let a = area(j, id)?;
            if let Some(after) = outcome(j, a, source, target.as_deref())?
                && (activation::probe(&j.pool, &j.layout, &after)?
                    .status
                    .writable
                    || (!missing_ids(j, &after).is_empty()
                        && after.preset == SmartPreset::SuperSafe
                        && target.is_some()))
            {
                Ok(Observation::After)
            } else {
                Ok(Observation::Before)
            }
        }
        _ => Ok(Observation::Ambiguous),
    }
}
fn convert(dir: &str, a: &Area) -> Result<()> {
    super::compact::forget_interrupted(dir, &a.fs_uuid)?;
    let (data, meta) = health::area_profiles(a, a.legs.len())?;
    let balance = || {
        command(
            "btrfs",
            &[
                "balance",
                "start",
                "-f",
                &format!("-dconvert={data},soft"),
                &format!("-mconvert={meta},soft"),
                &format!("-sconvert={meta},soft"),
                dir,
            ],
        )
    };
    // btrfs can call the space for its first new system chunk used up although
    // it just made it. What is left is converted the second time.
    balance().or_else(|_| balance())?;
    command("btrfs", &["filesystem", "sync", dir])?;
    Ok(())
}
// Preserve previously scrubbed relocations. Never retire the source or
// clear the fence unless the interrupted area still has its original map.
pub(super) fn verify_stop(j: &Job, cursor: usize) -> Result<()> {
    let Some(Step::Reconfigure {
        area: id,
        target: None,
        ..
    }) = j.steps.get(cursor)
    else {
        return Err(invalid("removal already applied"));
    };
    let a = area(j, id)?;
    let dir = area_path(j, id)?;
    require(
        mounted(&dir, id, 5)? && matching(j, a, &dir)?,
        "device map changed",
    )?;
    require(
        command("btrfs", &["balance", "status", &dir])?.starts_with("No balance found"),
        "balance active",
    )?;
    let v = activation::probe(&j.pool, &j.layout, a)?;
    require(
        v.bindings == a.devices && v.status.writable && matching(j, a, &dir)?,
        "original profile unavailable",
    )
}
pub(super) fn apply(store: &mut Store, j: &Job, step: &Step) -> Result<()> {
    let journal = &store.journal;
    let Step::Reconfigure {
        area: id,
        source,
        target,
    } = step
    else {
        return Err(invalid("bad evacuation"));
    };
    let a = area(j, id)?;
    let root = area_path(j, id)?;
    require(mounted(&root, id, 5)?, "area unavailable for relocation")?;
    super::damage::note_before_change(journal, &j.pool, id, &j.id, &root)?;
    let next = projected(a, source, target.as_deref())?;
    let missing = j.layout.retired.iter().any(|m| &m.records_guid == source);
    if let Some(t) = target {
        let devid = a.devices[source].devid;
        // btrfs can also have a replace on record whose target is gone.
        if !missing {
            settle_replace(&root)?;
        }
        if matches!(target_state(j, id, t, devid)?, Target::Copying) {
            require(!live(j), "copy already started")?;
            let legs = activation::probe(&j.pool, &j.layout, a)?;
            command("umount", &[&root])?;
            drop_copy(j, id, t, devid, &legs, &root)?;
            let degraded = if !missing_ids(j, a).is_empty() {
                ",degraded"
            } else {
                ""
            };
            legs.mount(
                &format!("rw{degraded},nodev,nosuid,noexec,subvolid=5"),
                &root,
            )?;
            require(mounted(&root, id, 5)?, "administrative mount failed")?;
        }
    }
    if outcome(j, a, source, target.as_deref())?.is_none() {
        let verified = activation::probe(&j.pool, &j.layout, a)?;
        require(verified.status.readable, "source not readable")?;
        let src = &a.devices[source];
        let bytes = replacement_bytes(a, source)?;
        let devid = src.devid.to_string();
        if !missing {
            require(matching(j, a, &root)?, "source membership differs")?;
        }
        if let Some(t) = target {
            let m = member(j, t)?;
            let lv = activation::lv_path(&j.pool, m, id);
            let (_, free) = provision::report(&j.pool, m)?;
            if !std::path::Path::new(&lv)
                .try_exists()
                .map_err(unavailable)?
            {
                fits(
                    &placement::Space {
                        member: t.clone(),
                        disk_bytes: m.disk.size_bytes,
                        free_extents: free,
                        reserved_extents: 0,
                    },
                    std::iter::once(bytes),
                )?;
                super::linux::mutate_pv(
                    m,
                    "lvcreate",
                    &[
                        "--type",
                        "linear",
                        "--yes",
                        "--wipesignatures",
                        "y",
                        "--addtag",
                        "enz_lv",
                        "-n",
                        &format!("a{id}"),
                        "-l",
                        &(bytes / placement::EXTENT).to_string(),
                        &provision::vg(&j.pool, m),
                    ],
                )?;
            }
            require(
                command("blockdev", &["--getsize64", &lv])?.trim() == bytes.to_string()
                    && present(&lv, id, src.devid)?.is_none(),
                "ambiguous replacement target",
            )?;
            if missing && !live(j) {
                require(
                    a.preset != SmartPreset::Fast && !missing_ids(j, a).is_empty(),
                    "invalid missing map",
                )?;
                command("umount", &[&root])?;
                verified.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &root)?;
                require(mounted(&root, id, 5)?, "administrative mount failed")?;
                settle_replace(&root)?;
                super::pause("repair");
            }
            super::pause("before-replace");
            super::compact::forget_interrupted(&root, id)?;
            if !missing {
                super::go_back::note_start(journal, j, a, &root)?;
            }
            super::damage::copy_to(store, j, id, t, || {
                super::failpoint("repair")?;
                command("btrfs", &["replace", "start", "-B", &devid, &lv, &root]).map(drop)
            })?;
        } else {
            super::compact::forget_interrupted(&root, id)?;
            command(
                "btrfs",
                &["balance", "start", "-dusage=0", "-musage=0", &root],
            )?;
            super::failpoint("enospc")?;
            convert(&root, &next)?;
            // The disk only leaves once the others are known to be good.
            let home = super::damage::Home {
                pool: &j.pool,
                area: id,
                layout: &j.layout,
                root: &root,
            };
            super::disk_move::make_sound(
                &root,
                || {
                    let counts = super::writers::recent::errors_of(&root)?;
                    super::damage::accept_new(journal, &home, counts, |devid| {
                        member_with(j, id, devid)
                    })
                },
                || super::damage::forget(journal, &j.pool, id),
            )?;
            command("btrfs", &["device", "remove", &devid, &root])?;
        }
        command("btrfs", &["filesystem", "sync", &root])?;
    }
    if missing_ids(j, &next).is_empty() {
        store.during_replacement(j, || convert(&root, &next))?;
    }
    super::failpoint("relocate")
}
/// The page shows this. The command and its output belong in the log.
fn explained(j: &Job, e: crate::storage::Refusal) -> crate::storage::Refusal {
    if e.0 != "smart-provider-failed" {
        return e;
    }
    tracing::warn!(%e, "disk change stopped");
    let text = if !e.1.contains("No space left on device") {
        "The disk change stopped because a disk command failed. No files were deleted. Check that all disks of this pool are connected and healthy, then resume it."
    } else if j.operation == enzimos_server_protocol::SmartOperation::SmartPoolDiskRemove {
        "The other disks don't have enough free space for the files on this disk. No files were deleted. Cancel the removal, then delete files or add a disk before you try again."
    } else {
        "The pool doesn't have enough free space to finish the disk change. No files were deleted. Keep all disks of this pool connected."
    };
    crate::storage::Refusal(e.0, text.into())
}
/// Lets go of the removed disk, so that it can be erased without a restart.
fn close_source(j: &Job) {
    let Some(Step::RetireMember { source }) = j.steps.last() else {
        return;
    };
    let mut members = j.layout.members.iter();
    let Some(m) = members.find(|m| &m.records_guid == source) else {
        return;
    };
    let close = || -> Result<()> {
        let records = format!("/dev/disk/by-partuuid/{}", m.records_guid);
        if std::path::Path::new(&records)
            .try_exists()
            .map_err(unavailable)?
        {
            lvm_on(m, "vgchange", &["-an", &provision::vg(&j.pool, m)])?;
            super::crypto::close(m)?;
        }
        Ok(())
    };
    if let Err(e) = close() {
        tracing::warn!(pool = %j.pool, member = %source, %e, "removed disk is still open");
    }
}
impl Store {
    /// Only the copy and the read-back may run without Store. Do not mark
    /// either complete if the job or its source revision changed meanwhile.
    pub(super) fn during_replacement<T>(
        &mut self,
        job: &Job,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if !job.native_replacement() {
            return work();
        }
        require(super::replacing(&job.pool), "replacement lease missing")?;
        let done = self.unlocked(|_| work())?;
        let history = self.history(&job.pool)?;
        require(
            history.settled()
                && !history.destroyed
                && history.tip() == job.base.as_ref()
                && self.pending_job(&job.pool)?.as_ref() == Some(job),
            "disk replacement changed",
        )?;
        self.check_loss(&job.pool)?;
        Ok(done)
    }

    pub(super) fn run_topology(
        &mut self,
        j: &Job,
        provider: &mut (impl Provider + Send),
    ) -> Result<()> {
        let replacing = j.native_replacement();
        let lease = replacing
            .then(|| super::acquire_pool_lease(&j.pool, super::REPLACING))
            .transpose()?;
        if let Err(error) = self.move_areas(j, provider) {
            if live(j) {
                OPEN.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&j.pool);
            }
            // A stopped replacement needs an offline decision after loss.
            // Drain the surviving mounts only once the copy has stopped.
            // Loss notification can already be withdrawing Samba shares.
            // Let it reacquire Store before taking the same per-pool guard.
            if replacing && super::access::Changing::active(&j.pool) {
                self.unlocked(|_| {
                    for _ in 0..300 {
                        if !super::access::Changing::active(&j.pool) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Ok(())
                })?;
            }
            if replacing && self.pending_job(&j.pool)?.as_ref() == Some(j) {
                if tried(j, 1) < TRIES {
                    interrupted(j);
                }
                self.release_after_loss(&j.pool, &j.layout)?;
            }
            return Err(error);
        }
        if lease.is_some()
            && let Some(base) = &j.base
            && !super::writers::cohort::Cohort::lookup_all(&j.pool).is_empty()
        {
            self.advance_live(base)?;
        }
        Ok(())
    }

    fn move_areas(&mut self, j: &Job, provider: &mut (impl Provider + Send)) -> Result<()> {
        if j.only_retires() {
            self.relocate(j, provider)?;
            // The folders are open, and closing the disk takes seconds.
            if let Some(base) = &j.base {
                self.advance_live(base)?;
            }
            close_source(j);
            return Ok(());
        }
        let encrypted = j.layout.members.iter().any(|m| m.luks.is_some());
        if !j.degraded_repair() && !encrypted && !j.native_replacement() {
            self.relocate(j, provider).map_err(|e| explained(j, e))?;
            close_source(j);
            return Ok(());
        }
        let pool = &j.pool;
        require(
            matches!(self.reconcile(pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "unverified repair",
        )?;
        if self.history(pool)?.tip() == j.base.as_ref() {
            let base = j
                .base
                .as_ref()
                .ok_or_else(|| invalid("missing relocation base"))?;
            super::jobs::verify_layout(base, &j.layout)?;
            if encrypted {
                super::crypto::open_members(&self.journal, pool, &j.layout.members)?;
            }
        }
        if live(j) {
            return self.relocate(j, provider).map_err(|e| explained(j, e));
        }
        let moving = j.moving();
        let ids = moving.iter().map(String::as_str).collect::<Vec<_>>();
        self.detach_moving(j, &ids)?;
        let result = activation::isolated(pool, &ids, || self.relocate(j, provider));
        if result.is_ok() {
            close_source(j);
            if j.native_replacement() {
                // Only the moving areas were unmounted. Keep unrelated
                // read-only shares and their open files in place.
                self.activate(pool, false)?;
            } else {
                self.after_repair(pool)?;
            }
        } else if j.degraded_repair()
            && self.history(pool)?.tip() == j.base.as_ref()
            && let Err(e) = mount_maps(j, true)
        {
            tracing::warn!(%pool,%e,"repair remains offline");
        }
        result.map_err(|e| explained(j, e))
    }

    fn detach_moving(&mut self, j: &Job, ids: &[&str]) -> Result<()> {
        let pool = &j.pool;
        // A folder left mounted keeps the file system open, and btrfs then
        // refuses the half-copied disk.
        if !super::replacing(pool) {
            super::readiness::stop_pool(pool)?;
        }
        for id in ids {
            if super::replacing(pool) {
                self.close_home_folders(pool, id)?;
            }
            super::readiness::detach_area_folders(&j.layout, id).map_err(|e| {
                tracing::warn!(pool = %pool, area = %id, %e, "folder not detached");
                crate::storage::Refusal(
                    e.0,
                    "A program on this server is still using a folder of this pool. Close it or restart the server, then resume the disk change.".into(),
                )
            })?;
        }
        Ok(())
    }

    /// Only a job that was not begun can be cancelled. Following a decision that
    /// changes nothing takes it back to there, also after a cut in between.
    pub(super) fn end_without_change(&mut self, j: &Job, disks: Vec<RecordDisk>) -> Result<()> {
        let pool = &j.pool;
        self.commit_layout(
            pool,
            j.base.as_ref(),
            SmartOperation::SmartPoolAdjudicate,
            &j.plan_digest,
            &j.layout,
            &disks,
        )?;
        drop(disks);
        super::pause("copy-again-decided");
        self.follow_decision(pool)?;
        super::pause("copy-again-followed");
        self.cancel_job(pool, &j.id)?;
        super::pause("copy-again-ended");
        Ok(())
    }

    /// Ends a stopped replacement of a lost disk, so that its folders can open
    /// and the same copy starts again beside them. Its copy would begin anew in
    /// any case. `false`, and nothing changed, if it has to go on closed.
    fn end_to_open(&mut self, j: &Job) -> Result<bool> {
        let pool = &j.pool;
        super::expand::confirmed()?;
        // A cut can have come right after the decision to end it.
        self.follow_decision(pool)?;
        let Some(j) = &self.pending_job(pool)?.filter(|now| now.id == j.id) else {
            return Ok(false);
        };
        let (Some((source, target)), Some(base)) = (j.replaced_by(), &j.base) else {
            return Ok(false);
        };
        let l = &j.layout;
        let ids = j.moving();
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        // A shared folder lent to an app has its own mount, independent
        // of the app's storage. Keep the closed path for those folders.
        let used = || {
            let state = crate::storage::state::StateFiles::system();
            !super::workloads::on_disk(&state, pool, l, source)
                .1
                .is_empty()
                || ids.iter().any(|id| {
                    super::writers::cohort::Cohort::lookup_home(pool, id)
                        .is_some_and(|c| c.hosts_workloads())
                })
        };
        let begun = begun_again().get(pool).copied().unwrap_or(0);
        if tried(j, 0).max(begun) >= TRIES
            || member_in_use(l, target)
            || !may_stay_open(l, source)
            || !(l.areas.iter())
                .all(|a| !a.legs.iter().any(|m| m == source) || ids.contains(&&*a.fs_uuid))
            || (l.parity_sets.iter()).any(|set| set.has_member(source))
            || (l.fast_mirrors.iter())
                .any(|fm| fm.ssd_side.contains(source) || fm.hdd_side.contains(source))
            || used()
        {
            return Ok(false);
        }
        let _lease = super::acquire_pool_lease(pool, super::REPLACING)?;
        require(
            self.history(pool)?.tip() == Some(base)
                && matches!(self.reconcile(pool)?, super::Assembly::Fenced(ref id) if *id == j.id),
            "unverified repair",
        )?;
        super::jobs::verify_layout(base, l)?;
        for id in &ids {
            let root = area_path(j, id)?;
            super::damage::refuse_stopped(&self.journal, pool, &root, id)?;
        }
        super::crypto::open_members(&self.journal, pool, &l.members)?;
        self.detach_moving(j, &ids)?;
        activation::isolated(pool, &ids, || discard_copy(j, target))?;
        self.journal.replace(
            &again_path(pool),
            &Some(CopyAgain {
                source: source.into(),
                target: target.into(),
            }),
        )?;
        super::pause("copy-again-noted");
        let disks = (l.members.iter().cloned())
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.end_without_change(j, disks)?;
        if let Err(e) = self.advance_live(base) {
            tracing::warn!(pool, %e, "writers not told about the ended replacement");
        }
        tracing::info!(pool, "the folders open before the disk is copied again");
        Ok(true)
    }

    fn relocate(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        require(
            matches!(self.reconcile(&j.pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "topology not fenced",
        )?;
        let keep = matches!(j.steps.last(), Some(Step::KeepSource { .. }));
        let (Step::RetireMember { source } | Step::KeepSource { source }) = j
            .steps
            .last()
            .ok_or_else(|| invalid("missing retirement"))?
        else {
            return Err(invalid("bad retirement"));
        };
        let mut next = j.layout.clone();
        let h = self.history(&j.pool)?;
        if h.tip() == j.base.as_ref() {
            // Errors of a disk don't hold it back: a new disk is the way out, and
            // everything is read before this change ends.
            for id in j.moving() {
                let root = area_path(j, &id)?;
                if super::damage::refuse_stopped(&self.journal, &j.pool, &root, &id).is_ok() {
                    continue;
                }
                self.check_survivors_of(j, &id).map_err(|e| {
                    if j.degraded_repair() || j.goes_back().is_some() {
                        e
                    } else {
                        refused()
                    }
                })?;
            }
            if !live(j) {
                mount_maps(j, false)?;
            }
            if let Some((areas, source)) = j.goes_back() {
                for id in &areas {
                    super::go_back::reopen(&self.journal, j, id, source)?;
                }
            }
            self.execute(j, provider)?;
        } else {
            // The decision and all provider steps may have survived a reset
            // before end_job. No mounted filesystem is required to close it.
            let head = h
                .head
                .as_ref()
                .ok_or_else(|| invalid("missing relocation head"))?;
            let disks = head
                .required
                .iter()
                .cloned()
                .map(RecordDisk::open)
                .collect::<Result<Vec<_>>>()?;
            let (_, decided) = self.resolution(&j.pool, &disks)?;
            for step in &j.steps {
                if let Step::Reconfigure {
                    area: id,
                    source,
                    target,
                } = step
                {
                    let a = next
                        .areas
                        .iter_mut()
                        .find(|a| &a.fs_uuid == id)
                        .ok_or_else(|| invalid("unknown relocation area"))?;
                    *a = projected(a, source, target.as_deref())?;
                    if let Some(t) = target {
                        let found = decided
                            .areas
                            .iter()
                            .find(|x| &x.fs_uuid == id)
                            .and_then(|x| x.devices.get(t))
                            .ok_or_else(|| invalid("missing decided target"))?;
                        a.devices
                            .get_mut(t)
                            .ok_or_else(|| invalid("missing target"))?
                            .uuid = found.uuid.clone();
                    }
                }
            }
            if !keep
                && let Some(index) = next.members.iter().position(|m| m.records_guid == *source)
            {
                next.retired.push(next.members.remove(index));
            }
            return self.finish_folder(j, &next, &disks);
        }
        let _quiet = live(j)
            .then(|| super::writers::permits::quiet_replacement(j))
            .transpose()?;
        for step in &j.steps {
            if let Step::Reconfigure {
                area: id,
                source,
                target,
            } = step
            {
                let a = next
                    .areas
                    .iter_mut()
                    .find(|a| a.fs_uuid == *id)
                    .ok_or_else(|| invalid("unknown area"))?;
                let extended = target.as_ref().filter(|_| {
                    a.striped() && j.layout.retired.iter().any(|m| &m.records_guid == source)
                        || a.preset == SmartPreset::Safe
                            && a.legs.len() == 2
                            && a.devices
                                .values()
                                .any(|d| d.bytes > a.devices[source].bytes)
                });
                *a = outcome(j, a, source, target.as_deref())?
                    .ok_or_else(|| invalid("relocation not verified"))?;
                if let Some(t) = extended {
                    let d = &a.devices[t];
                    let root = area_path(j, id)?;
                    let sizes = || super::growth::sizes(&j.pool, member(j, t)?, id, d.devid);
                    let (lv, fs) = sizes()?;
                    require(lv == d.bytes && fs <= lv, "unexpected size of replacement")?;
                    if fs < lv {
                        command(
                            "btrfs",
                            &["filesystem", "resize", &format!("{}:{lv}", d.devid), &root],
                        )?;
                        command("btrfs", &["filesystem", "sync", &root])?;
                        require(sizes()? == (lv, lv), "replacement did not grow")?;
                    }
                }
                if live(j) {
                    let root = area_path(j, id)?;
                    command("btrfs", &["filesystem", "sync", &root])?;
                    super::linux::no_device_errors(&root)?;
                    let v = activation::probe(&j.pool, &j.layout, a)?;
                    let protected = health::assess(
                        a,
                        &v.tree,
                        &v.devices,
                        &a.legs.iter().cloned().collect(),
                        true,
                    );
                    require(
                        v.status.writable
                            && v.bindings == a.devices
                            && v.paths.len() == a.legs.len()
                            && protected.redundancy >= 1,
                        "the rebuilt mirror is not fully protected",
                    )?;
                }
            }
        }
        if !keep && let Some(index) = next.members.iter().position(|m| m.records_guid == *source) {
            next.retired.push(next.members.remove(index));
        }
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.finish_folder(j, &next, &disks)
    }
}

pub(super) fn member_in_use(l: &Layout, guid: &str) -> bool {
    l.areas.iter().any(|a| {
        a.legs.iter().any(|leg| leg == guid)
            || matches!(
                &a.policy,
                Some(pol) if matches!(&pol.scope, super::policy::DiskScope::Exact { members } if members.contains(guid))
            )
    }) || l.parity_sets.iter().any(|ps| ps.has_member(guid))
        || l.fast_mirrors
            .iter()
            .any(|fm| fm.ssd_side.contains(guid) || fm.hdd_side.contains(guid))
        || l.cache_attachments
            .iter()
            .any(|ca| ca.cache_members.contains(guid))
}

fn relocation_complete(
    old: bool,
    replacement: bool,
    missing: bool,
    replacing: bool,
) -> Result<bool> {
    require(
        !(old && replacement),
        "ambiguous old and replacement signatures",
    )?;
    if replacing {
        require(
            old || missing || replacement,
            "neither replacement leg is verified",
        )?;
        Ok(replacement)
    } else {
        Ok(!old)
    }
}
#[test]
fn relocation_recovery_requires_an_unambiguous_device_map() {
    assert!(relocation_complete(true, true, false, true).is_err());
    assert!(relocation_complete(false, false, false, true).is_err());
    assert!(!relocation_complete(true, false, false, true).unwrap());
    assert!(relocation_complete(false, true, false, true).unwrap());
    assert!(!relocation_complete(false, false, true, true).unwrap());
    assert!(relocation_complete(false, true, true, true).unwrap());
    assert!(relocation_complete(false, false, false, false).unwrap());
    assert!(!relocation_complete(true, false, false, false).unwrap());
}

/// btrfs clears the signature of a removed disk just before it commits the
/// removal. A power cut can keep only one of the two.
#[derive(Debug, PartialEq)]
enum CutRemoval {
    Agrees,
    /// The disk lost its signature, but the others still need it.
    Listed,
    /// The others go on without the disk, but it kept its signature.
    Released,
}
fn cut_removal(source: Option<u64>, newest: (u64, u64), staying: usize) -> CutRemoval {
    let (generation, devices) = newest;
    let staying = staying as u64;
    match source {
        None if devices == staying + 1 => CutRemoval::Listed,
        Some(old) if devices == staying && generation > old => CutRemoval::Released,
        _ => CutRemoval::Agrees,
    }
}
#[test]
fn a_removed_disk_is_let_go_only_when_the_others_list_one_less() {
    assert_eq!(cut_removal(Some(51), (53, 1), 1), CutRemoval::Released);
    assert_eq!(cut_removal(None, (40, 2), 1), CutRemoval::Listed);
    for (source, newest) in [
        (Some(51), (53, 2)),
        (Some(53), (53, 1)),
        (Some(54), (53, 1)),
        (Some(51), (53, 3)),
        (None, (53, 1)),
        (None, (53, 3)),
    ] {
        assert_eq!(cut_removal(source, newest, 1), CutRemoval::Agrees);
    }
}
/// The newest generation on the legs of this area and the number of devices
/// it lists.
fn newest_of(j: &Job, a: &Area) -> Result<(u64, u64)> {
    let mut newest = None;
    for id in &a.legs {
        let lv = activation::lv_path(&j.pool, member(j, id)?, &a.fs_uuid);
        let text = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
        let found = activation::read_super(&text, &a.fs_uuid)?;
        let recorded = &a.devices[id];
        require(
            found.devid == recorded.devid && found.uuid == recorded.uuid,
            "unexpected filesystem leg",
        )?;
        let devices = super::go_back::field(&text, "num_devices\t")?;
        newest = newest.max(Some((found.generation, devices)));
    }
    newest.ok_or_else(|| invalid("empty area"))
}
/// The generation of a superblock that may lack its signature.
pub(super) fn last_generation(lv: &str) -> Result<u64> {
    let text = command("btrfs", &["inspect-internal", "dump-super", "--force", lv])?;
    super::go_back::field(&text, "generation\t")
}
/// Whether the remaining disks still list this one, with nothing left on it.
fn listed_empty(j: &Job, a: &Area, disk: &super::records::Device) -> Result<bool> {
    let lvs = (a.legs.iter())
        .map(|id| Ok(activation::lv_path(&j.pool, member(j, id)?, &a.fs_uuid)))
        .collect::<Result<Vec<_>>>()?;
    // One disk alone need not hold a copy of the whole tree.
    let tree = activation::chunk_tree(lvs.iter().map(String::as_str))?;
    Ok(lists_empty(&tree, disk))
}
fn lists_empty(tree: &str, disk: &super::records::Device) -> bool {
    let item = format!("devid {} total_bytes 0 bytes_used 0", disk.devid);
    let mut lines = tree.lines().map(str::trim);
    lines.any(|l| l == item)
        && lines.find_map(|l| l.strip_prefix("uuid ")) == Some(disk.uuid.as_str())
}
/// Proves that an area is complete without a disk it had before.
fn opens_without(j: &Job, a: &Area, lv: &str, root: &str) -> Result<()> {
    command("udevadm", &["settle", "--timeout=15"])?;
    command("btrfs", &["device", "scan", lv])?;
    command("btrfs", &["device", "scan", "--forget", lv])?;
    let v = activation::probe(&j.pool, &j.layout, a)?;
    activation::mount_point(root)?;
    v.mount("ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5", root)?;
    let whole = matching(j, a, root);
    command("umount", &[root])?;
    require(whole?, "the remaining disks are not complete")
}

/// With `recovery`, areas that can be read come online read-only and the rest
/// stay closed for the repair.
pub(super) fn mount_maps(j: &Job, recovery: bool) -> Result<()> {
    for m in &j.layout.members {
        provision::report(&j.pool, m)?;
        lvm_on(
            m,
            "vgchange",
            &[
                "-ay",
                "--activationmode",
                "complete",
                &provision::vg(&j.pool, m),
            ],
        )?;
    }
    for step in &j.steps {
        if let Step::Reconfigure {
            area: id,
            source,
            target,
        } = step
            && let Err(e) = mount_map(j, id, source, target.as_deref(), recovery)
        {
            if !recovery {
                return Err(e);
            }
            tracing::warn!(pool = %j.pool, area = %id, %e, "area stays offline until the repair resumes");
        }
    }
    Ok(())
}

fn refused() -> super::Refusal {
    invalid(
        "The disk change can't continue, because the folder can't be opened for changes. This can happen after a file system error. The folder stays off the network. Keep all disks of this pool connected, and don't erase or reuse any of them.",
    )
}

fn mount_map(j: &Job, id: &str, source: &str, target: Option<&str>, recovery: bool) -> Result<()> {
    let a = area(j, id)?;
    let root = area_path(j, id)?;
    let mut held = mounted(&root, id, 5)?;
    if held && recovery {
        return activation::protect(&root, id);
    }
    if held && activation::option(&root, "rw")? {
        return Ok(());
    }
    let recorded = &a.devices[source];
    let mut done = projected(a, source, target)?;
    let missing = j.layout.retired.iter().any(|m| m.records_guid == source);
    let state = match target {
        Some(t) => target_state(j, id, t, recorded.devid)?,
        None => Target::Blank,
    };
    let mut old = None;
    if !missing {
        let lv = activation::lv_path(&j.pool, member(j, source)?, id);
        old = present(&lv, id, recorded.devid)?;
        if old.is_none()
            && matches!(state, Target::Copying)
            && restore_signature(&lv, id, recorded)?
        {
            old = present(&lv, id, recorded.devid)?;
        }
        // The copy is complete once the target has a device ID. The cut only
        // kept the signature on the old device, which gets no more writes.
        if let (Some(s), Target::Done(t)) = (&old, &state)
            && t.generation >= s.generation
        {
            command("wipefs", &["--all", &lv])?;
            old = None;
        }
    }
    if target.is_none() && !missing && !recovery && !held {
        let lv = activation::lv_path(&j.pool, member(j, source)?, id);
        let left = old.as_ref().map(|s| s.generation);
        let newest = newest_of(j, &done)?;
        match cut_removal(left, newest, done.legs.len()) {
            CutRemoval::Listed => {
                if last_generation(&lv)? <= newest.0
                    && listed_empty(j, &done, recorded)?
                    && restore_signature(&lv, id, recorded)?
                {
                    old = present(&lv, id, recorded.devid)?;
                }
            }
            CutRemoval::Released => {
                opens_without(j, &done, &lv, &root)?;
                command("wipefs", &["--all", &lv])?;
                old = None;
            }
            CutRemoval::Agrees => {}
        }
    }
    let copying = matches!(state, Target::Copying);
    let mut replacement = false;
    if let (Target::Done(found), Some(t)) = (state, target) {
        replacement = true;
        done.devices
            .get_mut(t)
            .ok_or_else(|| invalid("missing target"))?
            .uuid = found.uuid;
    }
    // Never mount the former device when a replacement carrying the same
    // devid also survived the cut.
    let completed = relocation_complete(old.is_some(), replacement, missing, target.is_some())?;
    let v = activation::probe(&j.pool, &j.layout, if completed { &done } else { a })?;
    require(v.status.readable, "no authoritative source")?;
    let readonly = recovery || (missing && !completed);
    if held && copying && !readonly {
        // Opened for writing here, btrfs would carry on with the paused copy
        // and can finish it with a part missing.
        command("umount", &[&root])?;
        held = false;
    }
    if held {
        // Recovery closed this mount to writes. After a file system error the
        // kernel refuses to open it again.
        if !readonly {
            command("mount", &["-o", "remount,rw", &root]).map_err(|e| {
                tracing::warn!(pool = %j.pool, area = id, %e, "area not reopened");
                refused()
            })?;
            super::compact::forget_interrupted(&root, id)?;
        }
        return Ok(());
    }
    activation::mount_point(&root)?;
    if copying && let Some(t) = target {
        let lv = activation::lv_path(&j.pool, member(j, t)?, id);
        if readonly {
            // Unmounting a replace that never resumed leaves the devices it
            // copies between busy until the next restart on some kernels.
            // Keep both out of a read-only mount.
            require(missing, "the copy has to resume first")?;
            command("btrfs", &["device", "scan", "--forget", &lv])?;
        } else {
            drop_copy(j, id, t, recorded.devid, &v, &root)?;
        }
    }
    let opts = if readonly {
        "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
    } else if !missing_ids(j, &done).is_empty() {
        "rw,degraded,nodev,nosuid,noexec,subvolid=5"
    } else {
        "rw,nodev,nosuid,noexec,subvolid=5"
    };
    let result = v.mount(opts, &root);
    if result.is_err() && !recovery && !copying && target.is_some() && (completed || !missing) {
        // btrfs refuses a normal mount while it has a replace on record and
        // finds no target. The target never got its superblock, or an fsync
        // already gave it the old device's ID before the switch was committed.
        // Every leg was verified above, so nothing else can be absent.
        forget_replace(&v, &root)?;
        v.mount(opts, &root)?;
    } else {
        result?;
    }
    if readonly {
        return Ok(());
    }
    super::compact::forget_interrupted(&root, id)
}

impl Store {
    /// Bring the homes an interrupted relocation does not touch online. The
    /// layout still records their device map. A home behind an SSD cache waits
    /// for the relocation, and one that fails does not hold back the others.
    pub(super) fn activate_unmoved(
        &mut self,
        pool: &str,
        layout: &Layout,
        moving: &BTreeSet<String>,
    ) -> Result<Vec<SmartArea>> {
        for m in &layout.members {
            if let Err(e) = provision::report(pool, m).and_then(|_| {
                lvm_on(
                    m,
                    "vgchange",
                    &[
                        "-ay",
                        "--activationmode",
                        "complete",
                        &provision::vg(pool, m),
                    ],
                )
            }) {
                tracing::warn!(pool, member = %m.records_guid, %e, "disk volumes not activated");
            }
        }
        let cached = |home: &str| layout.cache_attachments.iter().any(|c| c.home_id == home);
        let mut statuses = Vec::new();
        for a in layout.areas.iter().filter(|a| !moving.contains(&a.fs_uuid)) {
            if layout.home_given_up(&a.fs_uuid) {
                super::absence::close(pool, layout, &a.fs_uuid)?;
                continue;
            }
            if cached(&a.fs_uuid) || cached(&a.fs_uuid.replace('-', "")) {
                activation::protect(&activation::path(pool, &a.fs_uuid), &a.fs_uuid)?;
                continue;
            }
            match mount_unmoved(pool, layout, a) {
                Ok(status) => statuses.push(status),
                Err(e) => {
                    activation::protect(&activation::path(pool, &a.fs_uuid), &a.fs_uuid)?;
                    tracing::warn!(pool, area = %a.fs_uuid, %e, "area stays offline");
                }
            }
        }
        for set in &layout.parity_sets {
            if layout.home_given_up(&set.fs_uuid) {
                super::absence::close(pool, layout, &set.fs_uuid)?;
                continue;
            }
            if set.state == super::records::ParitySetState::Initialising {
                continue;
            }
            let opened = if cached(&set.home_id) {
                Err(unavailable("cached home"))
            } else {
                self.check_parity_admitted(pool, &set.home_id)
                    .and_then(|_| {
                        super::parity::session::activate(
                            &self.journal,
                            pool,
                            set,
                            &layout.members,
                            false,
                            false,
                        )
                    })
            };
            if let Err(e) = opened {
                super::parity::session::fence(&self.journal, pool, set)?;
                tracing::warn!(pool, home = %set.home_id, %e, "parity set stays offline");
            }
        }
        let ledger = self.admission_ledger().ok();
        for fm in &layout.fast_mirrors {
            let charge = format!("{pool}:{}:fast-mirror", fm.home_id);
            if !ledger
                .as_ref()
                .is_some_and(|l| l.fast_mirrors.contains_key(&charge))
            {
                continue;
            }
            if let Err(e) =
                super::ssd_tier::open_fast_mirror(pool, fm, layout, &layout.members, &self.journal)
            {
                tracing::warn!(pool, home = %fm.home_id, %e, "FastMirror stays offline");
            }
        }
        Ok(statuses)
    }

    /// The layout and moving areas of an interrupted relocation whose result
    /// is not recorded yet.
    pub(super) fn unmoved(
        &self,
        pool: &str,
    ) -> Result<Option<(Revision, Layout, BTreeSet<String>)>> {
        let Some(job) = self.pending_job(pool)? else {
            return Ok(None);
        };
        let moving = job.moving();
        let Some(base) = job.base else {
            return Ok(None);
        };
        if moving.is_empty() || self.history(pool)?.tip() != Some(&base) {
            return Ok(None);
        }
        // The job log omits local state, including the missing slots of unrelated arrays.
        let mut layout = job.layout;
        layout.complete(self.local(pool, BTreeSet::new())?);
        Ok(Some((base, layout, moving)))
    }
}

fn mount_unmoved(pool: &str, layout: &Layout, a: &Area) -> Result<SmartArea> {
    let dir = activation::path(pool, &a.fs_uuid);
    let mut v = activation::probe(pool, layout, a)?;
    v.require_complete(a)?;
    let missing = a
        .legs
        .iter()
        .any(|id| layout.retired.iter().any(|m| &m.records_guid == id));
    let readonly = layout.home_degraded(&a.fs_uuid)
        || layout.writer_epoch_for(&a.fs_uuid).is_some()
        || !v.status.writable;
    if mounted(&dir, &a.fs_uuid, 5)? {
        let legs = v.paths.iter().map(String::as_str).collect::<Vec<_>>();
        require(
            super::readiness::verify_mount_backing_device_in_set(&dir, &legs)?,
            "reused area backing device mismatch",
        )?;
        if readonly {
            activation::protect(&dir, &a.fs_uuid)?;
        }
    } else {
        activation::mount_point(&dir)?;
        v.mount(
            if missing {
                "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
            } else if readonly {
                "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
            } else {
                "rw,nodev,nosuid,noexec,subvolid=5"
            },
            &dir,
        )?;
        require(mounted(&dir, &a.fs_uuid, 5)?, "area mount failed")?;
    }
    v.status.writable &= !readonly;
    Ok(v.status)
}

#[cfg(test)]
mod parity_retirement_tests {
    use super::*;
    use crate::storage::smart_pools::policy::{DiskScope, LayoutPolicy, MediaFilter, Recipe};
    use crate::storage::smart_pools::records::{
        ParityMember, ParitySet, ParitySetState, ParityTier, TierKind,
    };
    use std::collections::BTreeSet;

    #[test]
    fn only_the_areas_waiting_for_a_copy_hold_back_apps() {
        let (_dir, mut store, pool, mut layout, disks, _files) = super::super::tests::setup();
        super::super::tests::create(&mut store, &pool, &layout, &disks).unwrap();
        let source = layout.areas[0].legs[0].clone();
        let target = super::super::tests::member(3).records_guid;
        let area = layout.areas[0].fs_uuid.clone();
        let mut other = layout.areas[0].clone();
        other.fs_uuid = "20000000-0000-0000-0000-000000000002".into();
        other.legs[0] = super::super::tests::member(4).records_guid;
        layout.areas.push(other);
        let path = again_path(&pool);
        store
            .journal
            .replace(
                &path,
                &Some(CopyAgain {
                    source,
                    target: target.clone(),
                }),
            )
            .unwrap();
        assert_eq!(
            held_for_copy(&store, &pool, &layout).unwrap(),
            BTreeSet::from([area])
        );
        layout.local.missing.insert(target.clone());
        assert!(held_for_copy(&store, &pool, &layout).unwrap().is_empty());
        layout.local.missing.clear();
        begun_again().insert(pool.clone(), TRIES);
        assert!(held_for_copy(&store, &pool, &layout).unwrap().is_empty());
        begun_again().remove(&pool);
        layout.areas[0].legs[0] = target;
        assert!(held_for_copy(&store, &pool, &layout).unwrap().is_empty());
    }

    #[test]
    fn only_the_pinned_replacement_keeps_its_writer() {
        let (_dir, mut store, pool, mut layout, disks, _files) = super::super::tests::setup();
        let base = super::super::tests::create(&mut store, &pool, &layout, &disks).unwrap();
        let area = layout.areas[0].fs_uuid.clone();
        let source = layout.areas[0].legs[0].clone();
        layout.set_writer_home(area.clone(), super::super::nonce().unwrap());
        let mut job = Job {
            id: super::super::nonce().unwrap(),
            pool: pool.clone(),
            base: Some(base.clone()),
            layout,
            operation: SmartPoolDiskReplace,
            plan_digest: super::super::records::digest(b"replace"),
            steps: vec![Step::Reconfigure {
                area: area.clone(),
                source,
                target: Some(super::super::tests::member(3).records_guid),
            }],
        };
        let guard = Live { pool: pool.clone() };
        OPEN.lock().unwrap().insert(
            pool,
            Borrowed {
                base: base.clone(),
                steps: job.steps.clone(),
                _mounts: vec![],
            },
        );
        assert!(job.permits_sibling(Some(&base), &area));
        job.steps.push(Step::Fence {
            folder: String::new(),
        });
        assert!(!job.permits_sibling(Some(&base), &area));
        job.steps.pop();
        drop(guard);
        assert!(!job.permits_sibling(Some(&base), &area));
    }

    #[test]
    fn replay_projects_exact_membership_after_replacement() {
        let (_, _, _, mut layout, _, _) = super::super::tests::setup();
        let area = &mut layout.areas[0];
        area.policy = Some(LayoutPolicy {
            recipe: Recipe::Copies { n: 2 },
            scope: DiskScope::Exact {
                members: area.legs.iter().cloned().collect(),
            },
            media: MediaFilter::Any,
            cache: None,
        });
        let target = super::super::tests::member(3).records_guid;
        let after = projected(area, &area.legs[0], Some(&target)).unwrap();
        assert_eq!(
            after.policy.unwrap().scope,
            DiskScope::Exact {
                members: BTreeSet::from([area.legs[1].clone(), target]),
            }
        );
    }

    fn parity_layout() -> Layout {
        let m1 = super::super::tests::member(11);
        let m2 = super::super::tests::member(12);
        let m3 = super::super::tests::member(13);
        let m4 = super::super::tests::member(14);
        let parity_policy = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([
                    m1.records_guid.clone(),
                    m2.records_guid.clone(),
                    m3.records_guid.clone(),
                ]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        let part = |g: &str| ParityMember {
            absent: Default::default(),
            member_guid: g.into(),
            lv_uuid: "a".into(),
            dm_uuid: "b".into(),
            provided_data_sectors: 1000,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        };
        let m5 = super::super::tests::member(15);
        Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "p".into(),
            members: vec![m1.clone(), m2.clone(), m3.clone(), m4.clone(), m5.clone()],
            retired: vec![],
            areas: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            parity_sets: vec![ParitySet {
                home_id: "0123456789abcdef0123456789abcdef".into(),
                md_uuid: "00000000:00000000:00000000:00000001".into(),
                fs_uuid: "00000000-0000-0000-0000-000000000099".into(),
                data_offset_sectors: 262_144,
                chunk_bytes: 128 << 10,
                member_bytes: 512 << 20,
                state: ParitySetState::Ready,
                ready: None,
                marks: None,
                policy: parity_policy,
                members: [&m1, &m2, &m3].map(|m| part(&m.records_guid)).to_vec(),
                extra_tiers: vec![ParityTier {
                    tier_index: 1,
                    kind: TierKind::Raid1Mirror,
                    md_uuid: "00000000:00000000:00000000:00000002".into(),
                    devid: 2,
                    data_offset_sectors: 262_144,
                    chunk_bytes: 0,
                    member_bytes: 512 << 20,
                    state: ParitySetState::Ready,
                    members: vec![part(&m1.records_guid), part(&m5.records_guid)],
                }],
            }],
            folders: vec![],
        }
    }

    #[test]
    fn only_a_cache_that_was_taken_out_of_use_can_go_missing_unasked() {
        use super::super::{
            policy::CacheMode,
            ssd_tier::{CacheOwnership, tests::sample_record},
        };
        let mut layout = parity_layout();
        let home = layout.parity_sets[0].home_id.clone();
        let (ssd, disk) = (
            &layout.members[3].records_guid,
            &layout.members[0].records_guid,
        );
        let (ssd, both) = (
            BTreeSet::from([ssd.clone()]),
            BTreeSet::from([ssd.clone(), disk.clone()]),
        );
        let handoff = CacheOwnership::CleanHandoff {
            attachment_generation: 7,
            origin_uuid: layout.parity_sets[0].fs_uuid.clone(),
        };
        let mut cache = sample_record(CacheMode::WriteThrough, handoff);
        cache.home_id = home.clone();
        cache.origin_uuid = layout.parity_sets[0].fs_uuid.clone();
        cache.cache_members = ssd.clone();
        layout.cache_attachments.push(cache);
        assert!(layout.lost_only_unused_cache(&home, 7, &ssd));
        assert!(!layout.lost_only_unused_cache(&home, 7, &both));
        layout.local.missing = both;
        assert!(!layout.lost_only_unused_cache(&home, 7, &ssd));
        layout.local.missing = ssd.clone();
        layout.cache_attachments[0].mode = CacheMode::WriteBack;
        assert!(layout.lost_only_unused_cache(&home, 7, &ssd));
        assert!(!layout.lost_only_unused_cache(&home, 8, &ssd));
        assert!(!layout.lost_only_unused_cache("other", 7, &ssd));
        layout.cache_attachments[0].attachment_generation = 8;
        assert!(!layout.lost_only_unused_cache(&home, 8, &ssd));
        layout.cache_attachments[0].attachment_generation = 7;
        layout.cache_attachments[0].ownership = CacheOwnership::Bypassed {
            attachment_generation: 7,
            origin_uuid: layout.parity_sets[0].fs_uuid.clone(),
        };
        assert!(!layout.lost_only_unused_cache(&home, 7, &ssd));
        layout.cache_attachments[0].mode = CacheMode::WriteThrough;
        assert!(layout.lost_only_unused_cache(&home, 7, &ssd));
        layout.cache_attachments[0].ownership = CacheOwnership::Attached {
            attachment_generation: 7,
            mode: CacheMode::WriteThrough,
            exclusively_writethrough: true,
        };
        assert!(!layout.lost_only_unused_cache(&home, 7, &ssd));
    }

    #[test]
    fn replacement_follows_only_surviving_copies() {
        let (_, _, pool, mut layout, _, _) = super::super::tests::setup();
        let source = layout.areas[0].legs[0].clone();
        let peer = layout.areas[0].legs[1].clone();
        let spare = super::super::tests::member(6);
        let target = spare.records_guid.clone();
        layout.members.push(spare);
        let other = parity_layout();
        let parity = other.members[2].records_guid.clone();
        layout.members.extend(other.members);
        layout.parity_sets = other.parity_sets;
        let params = serde_json::json!({"member":source,"target":target,"confirm":layout.members[0].disk.serial});
        let (operation, steps) = plan(&layout, &params, "smart-pool-disk-replace").unwrap();
        let mut j = Job {
            id: "copy".into(),
            pool,
            base: None,
            layout,
            operation,
            plan_digest: String::new(),
            steps,
        };
        assert!(j.outlives([parity.as_str()].into_iter()));
        use super::super::{
            policy::CacheMode,
            ssd_tier::{CacheOwnership, tests::sample_record},
        };
        let mut cache = sample_record(
            CacheMode::WriteThrough,
            CacheOwnership::Attached {
                mode: CacheMode::WriteThrough,
                attachment_generation: 1,
                exclusively_writethrough: true,
            },
        );
        cache.home_id = j.layout.parity_sets[0].home_id.clone();
        let ssd = super::super::tests::member(14).records_guid;
        cache.cache_members = BTreeSet::from([ssd.clone()]);
        j.layout.cache_attachments.push(cache);
        assert!(j.outlives([parity.as_str()].into_iter()));
        assert!(!j.outlives([ssd.as_str()].into_iter()));
        j.layout.cache_attachments[0].mode = CacheMode::WriteBack;
        assert!(!j.outlives([parity.as_str()].into_iter()));
        j.layout.cache_attachments.clear();
        assert!(j.outlives([peer.as_str()].into_iter()));
        let mut a = j.layout.areas[0].clone();
        assert!(survivor_map(&j, &a, &peer, |_, _| Ok(Target::Copying)).is_ok());
        j.layout.retired.push(j.layout.members.remove(1));
        assert!(super::super::go_back::evidence_legs(&j, &a).eq([&source]));
        a.legs.retain(|m| m != &peer);
        a.devices.remove(&peer);
        a.preset = SmartPreset::Fast;
        j.layout.areas[0] = a.clone();

        assert!(j.outlives([source.as_str()].into_iter()));
        assert!(survivor_map(&j, &a, &source, |_, _| Ok(Target::Copying)).is_err());
        let next = survivor_map(&j, &a, &source, |_, devid| {
            Ok(Target::Done(activation::Super {
                devid,
                uuid: "new".into(),
                generation: 1,
            }))
        })
        .unwrap();
        assert_eq!(next.legs, [target]);
    }

    #[test]
    fn only_the_disk_a_lost_copy_is_made_from_returns_by_itself() {
        let (_, _, pool, mut layout, _, _) = super::super::tests::setup();
        let lost = layout.areas[0].legs[0].clone();
        let source = layout.areas[0].legs[1].clone();
        let (spare, other) = (
            super::super::tests::member(6),
            super::super::tests::member(7),
        );
        let (target, other) = (spare.records_guid.clone(), {
            layout.members.push(other);
            layout.members.last().unwrap().records_guid.clone()
        });
        layout.members.push(spare);
        let id = layout.areas[0].fs_uuid.clone();
        let mut j = Job {
            id: "copy".into(),
            pool,
            base: None,
            layout,
            operation: enzimos_server_protocol::SmartOperation::SmartPoolDiskReplace,
            plan_digest: String::new(),
            steps: vec![Step::Reconfigure {
                area: id,
                source: lost.clone(),
                target: Some(target.clone()),
            }],
        };
        assert!(!j.lost_source([source.as_str()].into_iter()));
        let old = j.layout.members.iter().position(|m| m.records_guid == lost);
        let old = j.layout.members.remove(old.unwrap());
        j.layout.retired.push(old);
        assert!(j.lost_source([source.as_str()].into_iter()));
        for gone in [
            &[][..],
            &[target.as_str()],
            &[other.as_str()],
            &[lost.as_str()],
            &[source.as_str(), target.as_str()],
        ] {
            assert!(!j.lost_source(gone.iter().copied()), "{gone:?}");
        }
    }

    #[test]
    fn member_in_use_blocks_retiring_parity_members_and_exact_pins() {
        let layout = parity_layout();
        let [m1, _, _, m4, m5] = layout.members.as_slice() else {
            unreachable!()
        };
        assert!(member_in_use(&layout, &m1.records_guid));
        assert!(!member_in_use(&layout, &m4.records_guid));
        let home = &layout.parity_sets[0].home_id;
        assert!(super::super::ssd_tier::check_cacheable(&layout, home).is_err());
        for (m, allowed) in [(m1, false), (m4, true), (m5, false)] {
            let params = serde_json::json!({"member": m.records_guid, "confirm": m.disk.serial});
            assert_eq!(
                plan(&layout, &params, "smart-pool-disk-remove").is_ok(),
                allowed
            );
        }
    }
}
