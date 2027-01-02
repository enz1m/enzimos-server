//! Checks everything a pool stores: parity sets, FastMirrors and areas. A
//! check that leaves something out never counts as completed.
use super::journal::Journal;
use super::media::RecordDisk;
use super::records::{ParitySetState, digest as hash, encode};
use super::store::IntentMount;
use super::{Layout, Result, Store, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

/// Giving up on a busy store wastes hours of checking and leaves parity
/// storage read-only, so outlast long changes to other pools.
pub(super) const STORE_WAIT: Duration = Duration::from_secs(15 * 60);

/// The time until a home is read again whose check did not pass.
const RETRY: i64 = 24 * 60 * 60;

/// Pools whose check ends because one of their disks leaves.
static ENDING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) struct Ending(String);

impl Ending {
    pub(super) fn begin(pool: &str) -> Self {
        let mut all = ENDING.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(pool.to_owned());
        Self(pool.to_owned())
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        let mut all = ENDING.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.0);
    }
}

fn ending(pool: &str) -> bool {
    let all = ENDING.lock().unwrap_or_else(|e| e.into_inner());
    all.contains(pool)
}

fn goes_on(pool: &str) -> Result<()> {
    require(!ending(pool), "the check ended because a disk leaves")
}

/// Whether a check only failed because it had to end.
fn cut_short(pool: &str) -> bool {
    ending(pool) || super::writers::cohort::ended_by_stop()
}

/// What a check is for. Only a planned one makes room for saves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cause {
    /// Its time has come, and nobody waits for it.
    Planned,
    /// Someone or a repair waits for it.
    Asked,
    /// The set was cut off, and may need only its marked areas repaired.
    Stop,
}

/// Runs what is due on every pool. Checks take hours and get their own
/// threads, so other pools stay maintained.
pub fn maintain(mount: &IntentMount, now: i64) -> Result<()> {
    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    if let Err(e) = super::parity::rebuild::resume_all(mount) {
        tracing::warn!(%e, "disk repairs deferred");
    }
    if let Err(e) = super::parity::reshape::resume_all(mount) {
        tracing::warn!(%e, "parity changes deferred");
    }
    if let Err(e) = super::ready::resume(mount) {
        tracing::warn!(%e, "preparing the rest of the disks deferred");
    }
    if let Err(e) = super::disk_move::resume_all(mount) {
        tracing::warn!(%e, "interrupted disk changes deferred");
    }
    let (due, unseen, stopped, reported, held, full, result) = {
        let mut s = Store::until_change(mount.clone())?;
        require(
            !super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        let (mut due, unseen, result) = s.maintenance(now)?;
        let mut reported = s.enrolled_pools()?;
        reported.retain(|pool| {
            !due.contains(pool)
                && !super::pool_busy(pool)
                && !to_read(&s, pool, now)
                    .unwrap_or_else(|e| {
                        tracing::warn!(pool, %e, "check after disk errors deferred");
                        vec![]
                    })
                    .is_empty()
        });
        let mut stopped = s.enrolled_pools()?;
        let mut full = stopped.clone();
        full.retain(|pool| !due.contains(pool) && super::compact::due(&s, pool).unwrap_or(false));
        stopped.retain(|pool| {
            !reported.contains(pool) && !super::pool_busy(pool) && {
                let stopped = interrupted(&s, pool);
                if let Some(e) = super::news(pool, "interrupted", &stopped) {
                    tracing::warn!(pool, %e, "interrupted parity check deferred");
                }
                stopped.unwrap_or(false)
            }
        });
        // The marked areas come first, so that people can save during the check.
        due.retain(|pool| !stopped.contains(pool));
        let mut held = s.enrolled_pools()?;
        held.retain(|pool| {
            super::absence::holds_disks(pool)
                && !super::pool_busy(pool)
                && ![&due, &reported, &stopped].iter().any(|p| p.contains(pool))
        });
        (due, unseen, stopped, reported, held, full, result)
    };
    if super::writers::cohort::stopping() {
        return result;
    }
    for pool in &full {
        if let Err(e) = super::compact::maintain(mount, pool) {
            tracing::warn!(pool, %e, "deleted files still take up room");
        }
    }
    for pool in stopped {
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-check".into())
            .spawn(move || {
                if let Err(e) = check_interrupted(&mount, &pool, now) {
                    tracing::warn!(pool, %e, "parity check after a restart did not pass");
                }
            })
            .map_err(invalid)?;
    }
    for pool in held {
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-check".into())
            .spawn(move || {
                let done = leave_out_behind(&mount, &pool);
                if let Some(e) = super::news(&pool, "behind", &done) {
                    tracing::warn!(pool, %e, "a disk that stopped early stays in for now");
                }
            })
            .map_err(invalid)?;
    }
    for pool in reported {
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-check".into())
            .spawn(move || {
                if let Err(e) = check_reported(&mount, &pool, now) {
                    tracing::warn!(pool, %e, "check after disk errors did not pass");
                }
            })
            .map_err(invalid)?;
    }
    for pool in due {
        let review = hash(&encode(&(&pool, now))?);
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-check".into())
            .spawn(move || {
                if let Err(e) = check_pool(&mount, &pool, &review, false) {
                    tracing::warn!(pool, %e, "scheduled pool check did not pass");
                }
            })
            .map_err(invalid)?;
    }
    for (revision, layout) in unseen {
        if let Err(e) = super::audit::scan(mount, &revision, &layout, now) {
            tracing::warn!(pool = revision.pool, %e, "files not looked through yet");
        }
    }
    result
}

fn interrupted(s: &Store, pool: &str) -> Result<bool> {
    let h = s.history(pool)?;
    if h.destroyed || !h.settled() || h.tip().is_none() || s.pending_job(pool)?.is_some() {
        return Ok(false);
    }
    if let Some(layout) = super::absence::known_layout(&s.journal, pool)?
        && layout.parity_sets.iter().all(|set| {
            !super::parity::session::interrupted(pool, &set.home_id)
                && super::parity::session::paused(pool, &set.home_id)
                    != Some(super::parity::session::Pause::Fault)
        })
    {
        return Ok(false);
    }
    let layout = s.verified_layout(pool)?;
    if s.cache_has_to_go(pool, &layout) {
        return Ok(false);
    }
    // Until editing is restored the other folders would wait for this check too.
    // A closed one may stay closed for long.
    if !layout.unverified_homes().is_empty()
        && super::writers::cohort::Cohort::lookup_all(pool).is_empty()
    {
        return Ok(false);
    }
    Ok(super::parity::reshape::pending_job(&s.journal, pool)?
        .is_none_or(|job| super::parity::reshape::live::active(&job))
        && super::parity::rebuild::current(&s.journal, pool, &layout)?.is_none()
        && layout.parity_sets.iter().any(|set| {
            if set.state == ParitySetState::Ready
                && !layout.home_degraded(&set.fs_uuid)
                && super::parity::session::paused(pool, &set.home_id)
                    == Some(super::parity::session::Pause::Fault)
                && !held(pool, &layout, set)
                && let Err(e) = super::parity::session::check_return(
                    &s.journal,
                    pool,
                    set,
                    layout
                        .cache_attachments
                        .iter()
                        .find(|c| c.home_id == set.home_id),
                )
            {
                tracing::debug!(pool, %e, "returned set not ready for a check");
            }
            waits(pool, &layout, set) && !held(pool, &layout, set)
        }))
}

fn waits(pool: &str, layout: &Layout, set: &super::records::ParitySet) -> bool {
    set.state == ParitySetState::Ready
        && !layout.home_degraded(&set.fs_uuid)
        && super::parity::session::interrupted(pool, &set.home_id)
        // Nothing can be checked until its disks agree again.
        && super::parity::session::left_behind(pool, &set.home_id).is_ok_and(|b| b.is_empty())
}

fn held(pool: &str, layout: &Layout, set: &super::records::ParitySet) -> bool {
    super::readiness::held_open(pool, layout, &set.fs_uuid).unwrap_or(true)
}

pub(super) fn check_interrupted(mount: &IntentMount, pool: &str, now: i64) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, "smart-parity-set-scrub")?;
    let layout = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        if !interrupted(&s, pool)? {
            return Ok(());
        }
        s.verified_layout(pool)?
    };
    let review = hash(&encode(&(pool, now))?);
    let mut problems = BTreeMap::new();
    for set in layout
        .parity_sets
        .iter()
        .filter(|set| waits(pool, &layout, set) && !held(pool, &layout, set))
    {
        let checked = check_parity_set(mount, pool, &set.home_id, &review, Cause::Stop).map(drop);
        if checked.is_err() {
            if super::writers::cohort::ended_by_stop() {
                return checked;
            }
            let journal = Journal::pin(mount.clone(), false)?;
            super::parity::session::failed_return(&journal, pool, set)?;
            if waits(pool, &layout, set) {
                return checked;
            }
        }
        note(&mut problems, &layout, &set.fs_uuid, checked);
    }
    let Some(problem) = summary(&problems) else {
        return Ok(());
    };
    let journal = Journal::pin(mount.clone(), false)?;
    let mut found = Findings::read(&journal, pool)?;
    found.problems.extend(problems);
    found.save(&journal, pool)?;
    Err(invalid(problem))
}

static ATTEMPTED: Mutex<BTreeMap<(String, String), String>> = Mutex::new(BTreeMap::new());

fn returned(pool: &str, layout: &Layout, area: &str) -> Option<String> {
    let home = layout.areas.iter().find(|a| a.fs_uuid == area)?;
    let [leg] = home.legs.as_slice() else {
        return None;
    };
    if layout.lost(leg) || layout.caches(area).next().is_some() || layout.home_given_up(area) {
        return None;
    }
    let member = layout.members.iter().find(|m| m.records_guid == *leg)?;
    let seq = super::failing::seq(member)?;
    let mount = super::readiness::mount_id(&super::activation::path(pool, area)).ok()?;
    super::damage::reopened(pool, area, mount).then_some(seq)
}

fn to_read(s: &Store, pool: &str, now: i64) -> Result<Vec<String>> {
    let mut homes = super::damage::reported(&s.journal, pool)?;
    let mut closed = super::damage::file_system_errors(&s.journal, pool)?;
    let h = s.history(pool)?;
    if (homes.is_empty() && closed.is_empty())
        || h.destroyed
        || !h.settled()
        || h.tip().is_none()
        || s.pending_job(pool)?.is_some()
        || super::disk_move::open_job(s, pool)?.is_some()
        || super::parity::reshape::pending_job(&s.journal, pool)?.is_some()
        || s.fast_mirror_replacement(pool)?.is_some()
    {
        return Ok(vec![]);
    }
    let layout = s.verified_layout(pool)?;
    if s.cache_has_to_go(pool, &layout)
        || super::parity::rebuild::current(&s.journal, pool, &layout)?.is_some()
    {
        return Ok(vec![]);
    }
    for home in super::damage::cache_faults(&s.journal, pool)? {
        closed.remove(&home);
    }
    for area in &closed {
        homes.entry(area.clone()).or_default();
    }
    Ok(homes
        .into_iter()
        .filter(|(area, tried)| {
            if closed.contains(area) {
                returned(pool, &layout, area).is_some_and(|seq| {
                    ATTEMPTED
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&(pool.to_owned(), area.clone()))
                        != Some(&seq)
                })
            } else {
                now - tried >= RETRY
            }
        })
        .filter(|(area, _)| {
            !layout.parity_sets.iter().any(|set| {
                    set.fs_uuid == *area
                        && super::parity::session::unproven(&s.journal, pool, &set.home_id)
                })
                && layout.homes().any(|home| home == area)
                && !layout.home_uses(area, |m| layout.local.missing.contains(m))
                && !super::ssd_tier::side_behind(pool, &layout, area, &s.journal).unwrap_or(true)
                // A Fast mirror can be read on the side that is left.
                && (!layout.home_stored_on(area, |m| layout.lost(m))
                    || layout.fast_mirrors.iter().any(|f| f.fs_uuid == *area))
        })
        .map(|(area, _)| area)
        .collect())
}

fn check_reported(mount: &IntentMount, pool: &str, now: i64) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, "smart-pool-scrub")?;
    let journal = Journal::pin(mount.clone(), false)?;
    let (homes, layout) = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        (to_read(&s, pool, now)?, s.verified_layout(pool)?)
    };
    let review = hash(&encode(&(pool, now))?);
    let mut problems = BTreeMap::new();
    for area in &homes {
        let set = layout.parity_sets.iter().find(|set| set.fs_uuid == *area);
        let connection = returned(pool, &layout, area);
        let checked = check_damaged(mount, pool, area, false).and_then(|_| match set {
            Some(set) => {
                check_parity_set(mount, pool, &set.home_id, &review, Cause::Asked).map(drop)
            }
            None => Ok(()),
        });
        if checked.is_err() && cut_short(pool) {
            return checked;
        }
        if let Some(seq) = connection {
            ATTEMPTED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((pool.to_owned(), area.clone()), seq);
        }
        super::damage::tried(&journal, pool, area, now)?;
        note(&mut problems, &layout, area, checked);
    }
    let mut found = Findings::read(&journal, pool)?;
    found.problems.retain(|area, _| !homes.contains(area));
    let problem = summary(&problems);
    found.problems.extend(problems);
    found.save(&journal, pool)?;
    problem.map_or(Ok(()), |problem| Err(invalid(problem)))
}

/// What the last check of a pool means for its owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Findings {
    /// Why an area did not pass, or the whole check under an empty key.
    problems: BTreeMap<String, String>,
    /// Damaged blocks of each member, repaired from the other disks.
    repaired: BTreeMap<String, u64>,
}

/// Errors that a clean check settled. Older versions refuse new fields in the
/// findings, so this has its own file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Settled {
    /// Failed reads and writes of each member, and all errors of each home
    /// where no member can be named.
    failed: BTreeMap<String, u64>,
    /// The latest errors of each member, oldest first.
    history: BTreeMap<String, Vec<Errors>>,
    /// Files without checksums that were there when a write failed, or when
    /// their home was not proven.
    unchecked: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Errors {
    at: i64,
    damaged: u64,
    failed: u64,
    unchecked: Vec<String>,
}

pub(super) fn keep_errors(
    j: &Journal,
    pool: &str,
    seen: BTreeMap<String, (u64, u64)>,
    unchecked: &[String],
) -> Result<()> {
    if seen.is_empty() && unchecked.is_empty() {
        return Ok(());
    }
    let mut found = Findings::read(j, pool)?;
    let mut settled = Settled::read(j, pool)?;
    for (member, (damaged, failed)) in seen {
        for (all, n) in [
            (&mut found.repaired, damaged),
            (&mut settled.failed, failed),
        ] {
            if n > 0 {
                *all.entry(member.clone()).or_default() += n;
            }
        }
        let history = settled.history.entry(member).or_default();
        history.push(Errors {
            at: crate::storage::now(),
            damaged,
            failed,
            unchecked: unchecked.to_vec(),
        });
        let old = history.len().saturating_sub(20);
        history.drain(..old);
    }
    for name in unchecked {
        if !settled.unchecked.contains(name) {
            settled.unchecked.push(name.clone());
        }
    }
    settled.save(j, pool)?;
    found.save(j, pool)
}

/// Called when the owner has looked at the files that no check can judge.
pub(super) fn forget_unchecked(j: &Journal, pool: &str) -> Result<()> {
    let mut settled = Settled::read(j, pool)?;
    if settled.unchecked.is_empty() {
        return Ok(());
    }
    settled.unchecked.clear();
    settled.save(j, pool)
}

impl Settled {
    fn path(pool: &str) -> String {
        format!("pools/{pool}/disk-history")
    }
    fn read(j: &Journal, pool: &str) -> Result<Self> {
        let key = Self::path(pool);
        if j.exists(&key)? {
            j.single(&key)
        } else {
            Ok(Self::default())
        }
    }
    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        j.replace(&Self::path(pool), self)
    }
}

impl Findings {
    fn path(pool: &str) -> String {
        format!("pools/{pool}/check-findings")
    }
    fn read(j: &Journal, pool: &str) -> Result<Self> {
        let key = Self::path(pool);
        if j.exists(&key)? {
            j.single(&key)
        } else {
            Ok(Self::default())
        }
    }
    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        for area in self.problems.keys().filter(|area| !area.is_empty()) {
            super::activation::look_ahead(pool, area, 1);
        }
        j.replace(&Self::path(pool), self)
    }
}

#[test]
fn settled_errors_leave_the_findings_readable_for_older_versions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("pools/p")).unwrap();
    let j = Journal::fixture(dir.path());
    let seen = BTreeMap::from([("disk".to_owned(), (3, 1))]);
    keep_errors(&j, "p", seen, &["Media/a".into()]).unwrap();
    let raw = encode(&Findings::read(&j, "p").unwrap()).unwrap();
    assert_eq!(raw, br#"{"problems":{},"repaired":{"disk":3}}"#);
    let settled = Settled::read(&j, "p").unwrap();
    assert_eq!(settled.failed["disk"], 1);
    assert_eq!(settled.history["disk"][0].unchecked, ["Media/a"]);
}

fn summary(problems: &BTreeMap<String, String>) -> Option<String> {
    if problems.is_empty() {
        return None;
    }
    Some(problems.get("").cloned().unwrap_or_else(|| {
        let all: Vec<&str> = problems.values().map(String::as_str).collect();
        format!("Some folders need attention. {}", all.join("; "))
    }))
}

fn only_interrupted(problems: &BTreeMap<String, String>) -> bool {
    let mut all = problems.values().flat_map(|p| p.split("; ")).peekable();
    all.peek().is_some() && all.all(|p| p.ends_with(super::parity::session::INTERRUPTED))
}

#[test]
fn an_interrupted_check_does_not_hide_damage() {
    let interrupted = format!("Media: {}", super::parity::session::INTERRUPTED);
    let mut problems = BTreeMap::from([("a".to_owned(), interrupted.clone())]);
    assert!(only_interrupted(&problems));
    problems.insert("b".into(), format!("Photos: damaged; {interrupted}"));
    assert!(!only_interrupted(&problems));
    assert!(!only_interrupted(&BTreeMap::new()));
}

/// Keeps why an area can't be saved to for the page.
pub(super) fn set_problem(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    area: &str,
    why: &str,
) -> Result<()> {
    let mut found = Findings::read(j, pool)?;
    found.problems.remove(area);
    note(&mut found.problems, layout, area, Err(invalid(why)));
    found.save(j, pool)
}

/// Drops what an earlier check said about an area that has now passed one.
pub(super) fn passed(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut found = Findings::read(j, pool)?;
    if found.problems.remove(area).is_none() {
        return Ok(());
    }
    found.save(j, pool)
}

/// The findings of the last check for the status of the pool.
pub(super) fn findings(j: &Journal, pool: &str, layout: &Layout) -> Result<Option<Value>> {
    let mut found = Findings::read(j, pool)?;
    let areas = layout.areas.iter().map(|a| &a.fs_uuid);
    let sets = layout.parity_sets.iter().map(|s| &s.fs_uuid);
    let mirrors = layout.fast_mirrors.iter().map(|m| &m.fs_uuid);
    let known: BTreeSet<&String> = areas.chain(sets).chain(mirrors).collect();
    found
        .problems
        .retain(|area, _| area.is_empty() || known.contains(area));
    let settled = Settled::read(j, pool)?;
    if found == Findings::default() && settled.failed.is_empty() && settled.unchecked.is_empty() {
        return Ok(None);
    }
    let disks = |of: &BTreeMap<String, u64>| -> Vec<Value> {
        let members = layout.members.iter();
        members
            .filter_map(|m| {
                let blocks = of.get(&m.records_guid)?;
                let history = settled.history.get(&m.records_guid);
                Some(json!({
                    "model": m.disk.model,
                    "serial": m.disk.serial,
                    "blocks": blocks,
                    "history": history,
                }))
            })
            .collect()
    };
    let folders = layout.folders.iter().filter(|f| {
        f.retained_until.is_none()
            && settled.failed.contains_key(&f.area)
            && !found.problems.contains_key(&f.area)
    });
    let folders: Vec<&String> = folders.map(|f| &f.name).collect();
    let areas = found.problems.keys().filter(|a| !a.is_empty());
    let areas: Vec<String> = areas.cloned().collect();
    // The check can't pass before the lost disk is replaced.
    let mut may_be_damaged = false;
    for set in &layout.parity_sets {
        if layout.home_stored_on(&set.fs_uuid, |m| layout.lost(m))
            && super::parity::rebuild::may_be_damaged(j, pool, set)?
        {
            may_be_damaged |= found.problems.remove(&set.fs_uuid).is_some();
        }
    }
    Ok(Some(json!({
        "problem": summary(&found.problems),
        "interrupted": only_interrupted(&found.problems),
        "mayBeDamaged": may_be_damaged,
        "areas": areas,
        "repaired": disks(&found.repaired),
        "failed": disks(&settled.failed),
        "folders": folders,
        "unchecked": settled.unchecked,
    })))
}

/// Whether a check found damage in the pool, or errors on one of these disks.
pub(super) fn doubts(j: &Journal, pool: &str, disks: &[&super::Member]) -> Result<bool> {
    let found = Findings::read(j, pool)?;
    let settled = Settled::read(j, pool)?;
    let errors = |m: &&super::Member| {
        let id = &m.records_guid;
        found.repaired.contains_key(id) || settled.failed.contains_key(id)
    };
    Ok(
        !found.problems.is_empty() && !only_interrupted(&found.problems)
            || disks.iter().any(errors),
    )
}

/// Lets go of what was noted about a part that was removed from the pool.
pub(super) fn forget(j: &Journal, pool: &str, area: &str) -> Result<()> {
    super::damage::clear(j, pool, area)?;
    let mut found = Findings::read(j, pool)?;
    if found.problems.remove(area).is_some() {
        found.save(j, pool)?;
    }
    Ok(())
}

pub(super) fn areas_with_problems(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    Ok(Findings::read(j, pool)?.problems.into_keys().collect())
}

/// The folders in which the last check found damaged files that a copy can hold
/// without an error, because they lie across several disks.
pub(super) fn damaged_folders(j: &Journal, pool: &str, layout: &Layout) -> Result<Vec<String>> {
    let found = Findings::read(j, pool)?;
    let mut damaged = Vec::new();
    for area in &layout.areas {
        let striped =
            area.preset == enzimos_server_protocol::SmartPreset::Fast && area.legs.len() > 1;
        if let Some(problem) = found.problems.get(&area.fs_uuid).filter(|_| striped) {
            let mut folders = layout.folders.iter().collect::<Vec<_>>();
            folders.retain(|f| f.area == area.fs_uuid && f.retained_until.is_none());
            damaged.extend(super::damage::damaged_folders(problem, &folders));
        }
    }
    Ok(damaged.into_iter().map(|f| f.id.clone()).collect())
}

// Separate from the schedule and disk findings. Only a check that reached
// its final report clears the reminder left by an interrupted manual run.
pub(super) fn manual_check(pool: &str) -> String {
    format!("pools/{pool}/manual-check")
}

// Read alongside the last known inventory, even while the store is busy.
// The pool lease outlives this entry and allows only one check at a time.
static CHECKS: Mutex<BTreeMap<String, (usize, usize)>> = Mutex::new(BTreeMap::new());

struct Check<'a>(&'a str);

impl Check<'_> {
    fn show(&self, done: usize, total: usize) {
        CHECKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.0.to_owned(), (done, total));
    }
}

impl Drop for Check<'_> {
    fn drop(&mut self) {
        CHECKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

pub(crate) fn show_progress(status: &mut Value) {
    let checks = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
    for pool in status["pools"].as_array_mut().into_iter().flatten() {
        if let Some((done, total)) = pool["pool"].as_str().and_then(|id| checks.get(id)) {
            pool["fileCheck"] = json!({"done": done, "total": total});
        }
    }
}

#[test]
fn file_check_progress_follows_its_pool_until_the_check_ends() {
    let inventory = || json!({"pools":[{"pool":"a"},{"pool":"b"}]});
    let check = Check("b");
    check.show(1, 3);
    let mut page = inventory();
    show_progress(&mut page);
    assert!(page["pools"][0]["fileCheck"].is_null());
    assert_eq!(page["pools"][1]["fileCheck"], json!({"done":1,"total":3}));
    drop(check);
    let mut page = inventory();
    show_progress(&mut page);
    assert_eq!(page, inventory());
}

/// A guided check can finish with folders still waiting for a disk. Keep
/// those findings and the missed scrub just as for any incomplete check.
pub(super) fn check_pool(
    mount: &IntentMount,
    pool: &str,
    review: &str,
    by_owner: bool,
) -> Result<Value> {
    let _lease = super::acquire_pool_lease(pool, "smart-pool-scrub")?;
    // The schedule may have changed while this waited for its turn.
    if !by_owner
        && !Store::open_wait(mount.clone(), STORE_WAIT)?.scrub_due(pool, crate::storage::now())?
    {
        return Ok(Value::Null);
    }
    let journal = Journal::pin(mount.clone(), false)?;
    let check = Check(pool);
    check.show(0, 0);
    let before = Findings::read(&journal, pool)?;
    let settled = Settled::read(&journal, pool)?;
    let mut problems = BTreeMap::new();
    let reminder = manual_check(pool);
    let result = check_everything(mount, &check, review, by_owner, &mut problems);
    if (result.is_err() || !problems.is_empty()) && cut_short(pool) {
        require(
            !ending(pool),
            "The check ended, so that the pool can go on without a disk.",
        )?;
        // A stopped check says nothing about the disks.
        return result.and_then(|_| Err(invalid("check interrupted")));
    }
    if let Err(e) = &result
        && problems.is_empty()
    {
        problems.insert(String::new(), e.1.clone());
    }
    let mut found = Findings::read(&journal, pool)?;
    let complete = result.is_ok() && problems.is_empty();
    found.problems = problems;
    if complete && found.repaired == before.repaired {
        found.repaired.clear();
    }
    found.save(&journal, pool)?;
    if by_owner || complete {
        let _ = journal.consume(&reminder);
    }
    let mut now = Settled::read(&journal, pool)?;
    if complete && by_owner && now == settled {
        // Reading says nothing about the files without checksums.
        now.failed.clear();
        now.save(&journal, pool)?;
    }
    if !complete {
        // Also stops a failing scheduled check from starting over at once.
        Store::open_wait(mount.clone(), STORE_WAIT)?.scrub_missed(pool, crate::storage::now())?;
    }
    result
}

fn check_everything(
    mount: &IntentMount,
    check: &Check<'_>,
    review: &str,
    by_owner: bool,
    problems: &mut BTreeMap<String, String>,
) -> Result<Value> {
    let pool = check.0;
    let layout = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        s.check_pool_admitted(pool)?;
        if by_owner && let Err(e) = s.remember_manual_check(pool) {
            tracing::warn!(pool, %e, "could not record the manual check");
        }
        s.verified_layout(pool)?
    };
    let mut checked_areas = BTreeSet::new();
    let mut waiting = BTreeMap::new();
    let mut guided = by_owner;
    let cause = if by_owner {
        Cause::Asked
    } else {
        Cause::Planned
    };
    // One step per home, then the final pass over the pool records.
    let total = layout.homes().filter(|h| !layout.home_given_up(h)).count() + 1;
    let mut finished = 0;
    check.show(finished, total);
    let mut record = |area: &str, result: Result<()>| {
        finished += 1;
        check.show(finished, total);
        if let Err(e) = &result {
            if let Some(step) = next_step(e) {
                waiting.insert(area.to_owned(), step);
            } else {
                guided = false;
            }
        } else {
            checked_areas.insert(area.to_owned());
        }
        note(problems, &layout, area, result);
    };
    let given_up = |area: &str| layout.home_given_up(area);
    require(
        layout.homes().any(|home| !given_up(home)),
        "every folder of this pool lost more disks than it can do without",
    )?;
    let lost = layout.homes().filter(|home| given_up(home));
    let mut done: BTreeSet<String> = lost.map(str::to_owned).collect();
    for area in layout.local.damaged.iter().filter(|a| !given_up(a)) {
        let checked = check_damaged(mount, pool, area, by_owner);
        if !matches!(checked, Ok(false)) {
            done.insert(area.clone());
            record(area, checked.map(drop));
        }
    }
    for set in layout
        .parity_sets
        .iter()
        .filter(|s| !done.contains(&s.fs_uuid))
    {
        let checked = match set.state {
            ParitySetState::Ready if set.absent().is_empty() => {
                check_parity_set(mount, pool, &set.home_id, review, cause).map(drop)
            }
            _ if !set.absent().is_empty() => Err(invalid("a disk of this storage is missing")),
            _ => Err(invalid("not checked, this storage needs repair first")),
        };
        record(&set.fs_uuid, checked);
    }
    let too_early: BTreeSet<_> = (layout.fast_mirrors.iter())
        .filter(|m| !done.contains(&m.fs_uuid) && super::first_pass::running(pool, m))
        .map(|m| m.fs_uuid.clone())
        .collect();
    for area in &too_early {
        record(area, Err(invalid(FIRST_PASS)));
    }
    for mirror in layout
        .fast_mirrors
        .iter()
        .filter(|m| !done.contains(&m.fs_uuid) && !too_early.contains(&m.fs_uuid))
    {
        let checked = check_fast_mirror(mount, pool, &layout, mirror, cause).map(drop);
        record(&mirror.fs_uuid, checked);
    }
    let mut scrubbed = BTreeSet::new();
    for area in layout
        .areas
        .iter()
        .filter(|a| !layout.local.damaged.contains(&a.fs_uuid) && !given_up(&a.fs_uuid))
    {
        // Homes grow while people save.
        let checked = Store::open_wait(mount.clone(), STORE_WAIT)
            .and_then(|s| {
                super::activation::home_writable(pool, &*s.verified_layout(pool)?, &area.fs_uuid)
            })
            .and_then(|()| read_area(mount, pool, &layout, &area.fs_uuid, by_owner));
        record(&area.fs_uuid, checked);
        scrubbed.insert(area.fs_uuid.clone());
    }
    scrubbed.extend(layout.local.damaged.iter().cloned());
    if let Some(problem) = summary(problems) {
        if !guided || super::writers::cohort::ended_by_stop() {
            return Err(invalid(problem));
        }
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let current = s.verified_layout(pool)?;
        let mut lines = Vec::new();
        let mut open = Vec::new();
        for area in checked_areas
            .iter()
            .chain(waiting.keys().filter(|a| !checked_areas.contains(*a)))
        {
            let names: Vec<_> = layout
                .folders
                .iter()
                .filter(|f| f.retained_until.is_none() && &f.area == area)
                .map(|f| f.name.as_str())
                .collect();
            let what = if names.is_empty() {
                "Storage without folders".to_owned()
            } else {
                names.join(", ")
            };
            if let Some(step) = waiting.get(area) {
                lines.push(format!("{what}: {step}"));
            } else {
                super::activation::home_writable(pool, &current, area)?;
                require(
                    !super::writers::awaits_check(pool, &current, area),
                    "check again",
                )?;
                open.extend(names);
            }
        }
        if !open.is_empty() {
            lines.insert(0, format!("{}: checked and open.", open.join(", ")));
        }
        return Ok(json!({"pool": pool, "checked": open, "checkSummary": lines.join(" ")}));
    }
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    let base = s
        .history(pool)?
        .tip()
        .cloned()
        .ok_or_else(|| invalid("missing pool head"))?;
    let layout = s.verified_layout(pool)?;
    let job = s.schedule_scrub(&base, &layout, review)?;
    s.scrubbed = scrubbed;
    if let Err(e) = s.drive_mounted(job.clone()) {
        s.defer_maintenance(&job)?;
        return Err(e);
    }
    let checked: Vec<_> = layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none() && !too_early.contains(&f.area))
        .filter(|f| !given_up(&f.area))
        .map(|f| f.name.clone())
        .collect();
    Ok(json!({"pool": pool, "checked": checked}))
}

const FIRST_PASS: &str = "wait for the first pass to finish, then check again.";

fn next_step(error: &super::Refusal) -> Option<&'static str> {
    match (error.0, error.1.as_str()) {
        ("smart-record-invalid", FIRST_PASS) => Some(FIRST_PASS),
        ("smart-record-invalid", "a disk of this storage is missing") => {
            Some("a disk is missing. Reconnect or replace it, then check again.")
        }
        (
            "smart-record-invalid",
            super::ssd_tier::SIDE_BEHIND
            | "not checked, one side of the Fast mirror is missing or being rebuilt"
            | "not checked, one side of the Fast mirror is missing",
        ) => Some(
            "the Fast mirror needs both disks. Reconnect the missing disk or finish rebuilding the mirror, then check again.",
        ),
        _ => None,
    }
}

#[test]
fn missing_disks_and_mirrors_can_wait_but_damage_fails() {
    assert_eq!(next_step(&invalid(FIRST_PASS)), Some(FIRST_PASS));
    assert!(next_step(&invalid("a disk of this storage is missing")).is_some());
    assert!(next_step(&invalid(super::ssd_tier::SIDE_BEHIND)).is_some());
    assert!(next_step(&invalid("its file system is damaged")).is_none());
    assert!(next_step(&unavailable("a disk of this storage is missing")).is_none());
}

/// Checks a home that Linux stopped writing to after a file system error, or
/// whose disks reported errors. Only a clean result lets anyone save there
/// again. Returns whether everything was read, or the usual check has to follow.
fn check_damaged(mount: &IntentMount, pool: &str, area: &str, by_owner: bool) -> Result<bool> {
    use super::linux::command;
    goes_on(pool)?;
    let journal = Journal::pin(mount.clone(), false)?;
    let mirror = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let layout = s.verified_layout(pool)?;
        let mut sets = layout.parity_sets.iter().filter(|p| p.fs_uuid == area);
        if sets.any(|p| super::parity::session::unread(pool, &p.home_id)) {
            return Ok(false);
        }
        let mut mirrors = layout.fast_mirrors.iter();
        let mirror = mirrors.find(|f| f.fs_uuid == area).cloned();
        require(
            mirror.is_none()
                || s.fast_mirror_replacement(pool)?.is_none()
                    && !layout.home_uses(area, |m| layout.local.missing.contains(m)),
            "not checked, one side of the Fast mirror is missing or being rebuilt",
        )?;
        require(
            !super::ssd_tier::side_behind(pool, &layout, area, &s.journal)?,
            super::ssd_tier::SIDE_BEHIND,
        )?;
        mirror
    };
    if !super::damage::file_system_errors(&journal, pool)?.contains(area) {
        return check_reads(mount, &journal, pool, area, by_owner);
    }
    let dev = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let layout = s.verified_layout(pool)?;
        s.check_home_loss(pool, &layout, area)?;
        let root = super::writers::home_mount_path(pool, &layout, area)?;
        if let Some(fm) = &mirror {
            // After an error its devices can refuse to work until they are
            // opened again, and that says nothing about the files.
            unmount(&s, pool, area)?;
            super::ssd_tier::unmount_fast_mirror(pool, fm)?;
            super::ssd_tier::hold_fast_mirror(pool, fm, &layout.members, &s.journal)?;
        }
        let args = ["-rn", "-o", "SOURCE", "--mountpoint", &root];
        let dev = command("findmnt", &args)?.trim().to_owned();
        unmount(&s, pool, area)?;
        dev
    };
    let consistent = command("btrfs", &["check", "--readonly", &dev]);
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    if consistent.is_err() {
        s.activate(pool, false)?;
        return Err(invalid("its file system is damaged"));
    }
    let layout = s.verified_layout(pool)?;
    if let Some(mirror) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == area) {
        drop(s);
        check_mirror(mount, pool, &layout, mirror)?;
        return Ok(true);
    }
    let set = layout.parity_sets.iter().find(|p| p.fs_uuid == area);
    if let Err(e) = no_loss(&s, pool, &layout, area, &dev) {
        s.activate(pool, false)?;
        return Err(e);
    }
    if let Some(set) = set {
        super::parity::session::allow_writes(pool, set)?;
    }
    let counts = finish_saves(&mut s, pool, &layout, area, &dev)?;
    let mut read = false;
    if let Some(set) = set {
        // The full check that follows keeps it read-only until it is done.
        super::parity::session::fence_for_check(&s.journal, pool, set)?;
        s = accept_parity(mount, s, pool, &layout, set, counts)?;
    } else {
        drop(s);
        read_and_repair(mount, pool, &layout, area, by_owner)?;
        read = true;
        s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    }
    unmount(&s, pool, area)?;
    reopen_checked(&mut s, pool, area)?;
    Ok(read)
}

/// Accepts the errors of a parity home before its check. That check makes the
/// parity fit what is on the disks, so it can't tell whether a file without
/// checksums is right. Those are kept for the owner. Listing them can take
/// long, so other pool work goes on meanwhile.
fn accept_parity(
    mount: &IntentMount,
    s: Store,
    pool: &str,
    layout: &Layout,
    set: &super::records::ParitySet,
    counts: super::writers::recent::ErrorCounts,
) -> Result<Store> {
    drop(s);
    let area = set.fs_uuid.as_str();
    let root = super::writers::home_mount_path(pool, layout, area)?;
    let home = super::damage::Home {
        pool,
        area,
        layout,
        root: &root,
    };
    let journal = Journal::pin(mount.clone(), false)?;
    let stopped = || super::damage::file_system_errors(&journal, pool).map(|e| e.contains(area));
    let before = stopped()?;
    let names = home.before_check(&journal, &counts)?;
    let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    let now = s.verified_layout(pool)?;
    s.check_home_loss(pool, &now, area)?;
    require(
        now.parity_sets.contains(set)
            && stopped()? == before
            && super::linux::mounted(&root, area, 5)?
            && super::writers::recent::errors_of(&root)? == counts,
        "this storage changed as the check started. Check again",
    )?;
    keep_errors(&s.journal, pool, BTreeMap::new(), &names)?;
    super::damage::accept(&s.journal, pool, area, counts)?;
    Ok(s)
}

/// An SSD or disk that comes back unchanged is used again as it is, so nothing
/// may be written without it as long as the loss is undecided.
fn no_loss(s: &Store, pool: &str, layout: &Layout, area: &str, dev: &str) -> Result<()> {
    s.check_home_loss(pool, layout, area)?;
    require(
        !super::writers::home_has_attached_cache(layout, area)
            || super::writers::home_expected_backing_devs(pool, layout, area)?
                .iter()
                .any(|expected| expected == dev),
        "its SSD cache is missing",
    )
}

/// Mounts a closed home once for writing. That finishes what was saved last,
/// which a read-only mount can't.
fn finish_saves(
    s: &mut Store,
    pool: &str,
    layout: &Layout,
    area: &str,
    dev: &str,
) -> Result<super::writers::recent::ErrorCounts> {
    use super::linux::command;
    no_loss(s, pool, layout, area, dev)?;
    let root = super::writers::home_mount_path(pool, layout, area)?;
    let alone = layout
        .areas
        .iter()
        .any(|a| a.fs_uuid == area && a.legs.iter().any(|leg| layout.lost(leg)));
    let options = if alone {
        "rw,degraded,nodev,nosuid,noexec,subvolid=5"
    } else {
        "rw,nodev,nosuid,noexec,subvolid=5"
    };
    // Behind a cache, the disk alone lacks what only the cache holds.
    let cached = super::writers::cache_attachment_for_home(layout, area).is_some();
    if let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == area && !cached) {
        super::activation::probe(pool, layout, a)?
            .mount(options, &root)
            .map_err(|e| saves_nothing(layout, area, e))?;
    } else {
        command("mount", &["-t", "btrfs", "-o", options, dev, &root])?;
    }
    let counts = command("btrfs", &["filesystem", "sync", &root])
        .map_err(|e| saves_nothing(layout, area, e))
        .and_then(|_| super::writers::recent::errors_of(&root));
    super::guard::verified_unmount(&root, area)?;
    s.activate(pool, false)?;
    counts
}

/// Reads a home whose file system is in order while its folders stay readable.
fn check_reads(
    mount: &IntentMount,
    journal: &Journal,
    pool: &str,
    area: &str,
    by_owner: bool,
) -> Result<bool> {
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    let layout = s.verified_layout(pool)?;
    s.check_home_loss(pool, &layout, area)?;
    let root = super::writers::home_mount_path(pool, &layout, area)?;
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        // The full check that follows keeps it read-only until it is done.
        super::parity::session::fence_for_check(journal, pool, set)?;
        // It can come up until here, and needs the check of the file system.
        require(
            !super::damage::file_system_errors(journal, pool)?.contains(area),
            "a file system error came up as the check started. Check again",
        )?;
        let counts = super::writers::recent::errors_of(&root)?;
        s = accept_parity(mount, s, pool, &layout, set, counts)?;
        let args = ["-rn", "-o", "SOURCE", "--mountpoint", &root];
        let dev = super::linux::command("findmnt", &args)?.trim().to_owned();
        if super::activation::unreplayed(std::slice::from_ref(&dev)) {
            no_loss(&s, pool, &layout, area, &dev)?;
            unmount(&s, pool, area)?;
            super::parity::session::allow_writes(pool, set)?;
            finish_saves(&mut s, pool, &layout, area, &dev)?;
        }
        super::damage::clear_reports(&s.journal, pool, area)?;
        return Ok(false);
    }
    if let Some(mirror) = layout.fast_mirrors.iter().find(|m| m.fs_uuid == area) {
        unmount(&s, pool, area)?;
        drop(s);
        check_mirror(mount, pool, &layout, mirror)?;
        return Ok(true);
    }
    let args = ["-rn", "-o", "SOURCE", "--mountpoint", &root];
    let dev = super::linux::command("findmnt", &args)?.trim().to_owned();
    // The kernel refuses to open a mount for writing that left a log behind, or
    // that was told to leave one, as while a disk was away.
    if super::activation::unreplayed(std::slice::from_ref(&dev)) {
        unmount(&s, pool, area)?;
        finish_saves(&mut s, pool, &layout, area, &dev)?;
    } else if super::activation::option(&root, "rescue=nologreplay")? {
        unmount(&s, pool, area)?;
        s.activate(pool, false)?;
    }
    drop(s);
    read_and_repair(mount, pool, &layout, area, by_owner)?;
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    if s.verified_layout(pool)?.writer_epoch_for(area).is_none() {
        // Nobody saved to it yet, so it is opened for writing at once.
        super::damage::clear(&s.journal, pool, area)?;
        super::absence::note_checked(pool, area);
        if let Err(e) = unmount(&s, pool, area) {
            tracing::warn!(pool, area, %e, "still in use after its check, opened for saving later");
            return Ok(true);
        }
    }
    reopen_checked(&mut s, pool, area)?;
    Ok(true)
}

fn unmount(s: &Store, pool: &str, area: &str) -> Result<()> {
    let layout = s.verified_layout(pool)?;
    let root = super::writers::home_mount_path(pool, &layout, area)?;
    super::writers::cohort::fence_home(pool, area);
    super::readiness::stop_area_folders(pool, area)?;
    super::readiness::detach_area_folders(&layout, area)?;
    super::guard::verified_unmount(&root, area)
}

impl Store {
    /// Opens homes again whose file system stopped, only for reading and as
    /// they are on the disks. Nothing is written, not even what the log still
    /// holds. The check of the home does that.
    pub(super) fn reopen_stopped(&mut self, pool: &str, layout: &Layout) -> Result<()> {
        let stopped = super::damage::file_system_errors(&self.journal, pool)?;
        super::writers::forget_attempts(pool, "stopped/", &stopped);
        if stopped.is_empty() || super::pool_busy(pool) {
            return Ok(());
        }
        let moving = super::disk_move::open_job(self, pool)?.map(|job| job.area_uuid);
        let mut result = Ok(());
        for a in &layout.areas {
            let area = a.fs_uuid.as_str();
            let key = (pool.to_owned(), format!("stopped/{area}"));
            // Without one of its disks or with an SSD cache, others decide.
            if !stopped.contains(area)
                || moving.as_deref() == Some(area)
                || a.legs.iter().any(|leg| layout.lost(leg))
                || layout.caches(area).next().is_some()
                || !super::writers::due(&key)
            {
                continue;
            }
            let opened = self.reopen_for_reading(pool, layout, area);
            super::writers::settled(key, opened.is_err());
            result = result.and(opened);
        }
        result
    }

    fn reopen_for_reading(&mut self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        let root = super::activation::path(pool, area);
        let opened = || -> Result<bool> {
            Ok(super::linux::mounted(&root, area, 5)?
                && super::damage::reopened(pool, area, super::readiness::mount_id(&root)?))
        };
        if opened()? {
            return Ok(());
        }
        super::readiness::require_closed(pool, layout, Some(area))?;
        unmount(self, pool, area)?;
        self.activate(pool, false)?;
        require(opened()?, "this storage could not be opened for reading")
    }
}

pub(super) fn remount_for_check(
    s: &mut Store,
    pool: &str,
    layout: &Layout,
    set: &super::records::ParitySet,
) -> Result<()> {
    require(!layout.home_given_up(&set.fs_uuid), "lost parity set")?;
    let root = super::parity::mount_path(pool, &set.home_id);
    let cached = super::writers::home_has_attached_cache(layout, &set.fs_uuid);
    let unreplayed = super::activation::option(&root, "rescue=nologreplay").unwrap_or(false);
    if !unreplayed && (cached || !super::parity::session::opened_readonly(pool, set)?) {
        return Ok(());
    }
    let devices = super::linux::btrfs_devices(&set.fs_uuid)?;
    unmount(s, pool, &set.fs_uuid)?;
    if unreplayed && let Err(e) = super::parity::session::try_log(&s.journal, pool, set, &devices) {
        s.activate(pool, false)?;
        return Err(e);
    }
    super::parity::session::allow_writes(pool, set)?;
    s.activate(pool, false)?;
    require(
        super::linux::mounted(&root, &set.fs_uuid, 5)?,
        "this storage went offline as the check started. Check again",
    )
}

fn check_mirror(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    mirror: &super::ssd_tier::FastMirrorRecord,
) -> Result<()> {
    let area = mirror.fs_uuid.as_str();
    let both = super::damage::Check::begin(pool, area);
    {
        let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        // It can be open without its other side, or refuse all work after an
        // error.
        super::ssd_tier::unmount_fast_mirror(pool, mirror)?;
        s.activate(pool, false)?;
    }
    let counts = check_fast_mirror(mount, pool, layout, mirror, Cause::Asked)?;
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    super::damage::accept(&s.journal, pool, area, counts)?;
    reopen_checked(&mut s, pool, area)?;
    drop(both);
    Ok(())
}

fn reopen_checked(s: &mut Store, pool: &str, area: &str) -> Result<()> {
    super::damage::clear(&s.journal, pool, area)?;
    super::absence::note_checked(pool, area);
    s.activate(pool, false)?;
    if s.verified_layout(pool)?.unverified_homes().contains(area) {
        s.verify_returned(pool, area)?;
    }
    Ok(())
}

/// Repairing needs a writable mount. The shares on it stay read-only.
fn read_and_repair(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    area: &str,
    by_owner: bool,
) -> Result<()> {
    use super::linux::command;
    let root = super::activation::path(pool, area);
    let journal = Journal::pin(mount.clone(), false)?;
    super::damage::forget_reopened(pool, area);
    command("mount", &["-o", "remount,rw", &root])?;
    let checked = takes_writes(&root)
        .map_err(|e| saves_nothing(layout, area, e))
        .and_then(|()| read_area(mount, pool, layout, area, by_owner));
    let noted = super::damage::note_stopped(&journal, pool, &root, area);
    let closed = command("mount", &["-o", "remount,ro", &root]);
    if let Err(e) = &closed {
        tracing::error!(pool, area, %e, "storage still open for writing after its check");
    }
    if let Err(e) = checked {
        if !matches!(noted, Ok(false)) || closed.is_err() {
            return Err(e);
        }
        let home = super::damage::Home {
            pool,
            area,
            layout,
            root: &root,
        };
        return super::damage::save_next_to_damage(&journal, &home, e);
    }
    noted?;
    closed.map(drop)
}

const ONLY_READABLE: &str = "its disk doesn't save anything any more, so its files can only be read. Copy them to another place, then take the disk out";

/// What the owner can do when nothing can be saved to a home. Only a home on one
/// disk, without a cache, blames that disk.
fn saves_nothing(
    layout: &Layout,
    area: &str,
    e: crate::operation::Refusal,
) -> crate::operation::Refusal {
    let mut areas = layout.areas.iter();
    let alone = areas.any(|a| a.fs_uuid == area && a.legs.len() == 1);
    if !alone || layout.caches(area).next().is_some() {
        return e;
    }
    tracing::warn!(area, %e, "still no new saves after an error");
    invalid(ONLY_READABLE)
}

/// A disk that still loses writes would only fail the check at its end.
fn takes_writes(root: &str) -> Result<()> {
    let before = super::writers::recent::errors_of(root)?;
    super::failing::commit(root)?;
    require(
        super::writers::recent::errors_of(root)? == before,
        "a disk still reports errors",
    )
}

fn read_area(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    area: &str,
    by_owner: bool,
) -> Result<()> {
    goes_on(pool)?;
    let journal = Journal::pin(mount.clone(), false)?;
    let root = super::activation::path(pool, area);
    let devices = layout.areas.iter().find(|a| a.fs_uuid == area);
    let member = |devid| {
        let mut devices = devices.into_iter().flat_map(|a| &a.devices);
        devices
            .find(|(_, d)| d.devid == devid)
            .map(|(m, _)| m.clone())
    };
    let paths = super::writers::recent::paths_to_read(&root)?;
    let home = super::damage::Home {
        pool,
        area,
        layout,
        root: &root,
    };
    let _pace = (paths.as_slice() == std::slice::from_ref(&root))
        .then(|| super::scrub_pace::watch(pool, &root, area).ok());
    super::damage::read_clean(&journal, &home, &paths, by_owner, member)
}

fn note(problems: &mut BTreeMap<String, String>, layout: &Layout, area: &str, checked: Result<()>) {
    let Err(e) = checked else { return };
    let names: Vec<&str> = layout
        .folders
        .iter()
        .filter(|f| f.area == area && f.retained_until.is_none())
        .map(|f| f.name.as_str())
        .collect();
    let what = if names.is_empty() {
        "storage without folders".to_owned()
    } else {
        names.join(", ")
    };
    // What a program printed helps nobody on the page.
    let raw = match e.0 {
        _ if e.1.starts_with("running md array") => true,
        "smart-provider-failed" | "smart-mount-withdrawal-failed" => true,
        "storage-state-unavailable" => !e.1.starts_with("not checked"),
        _ => false,
    };
    let why = if raw {
        tracing::warn!(area, %e, "check not finished");
        "the check could not finish. Check again"
    } else {
        &e.1
    };
    let problem = format!("{what}: {why}");
    problems
        .entry(area.to_owned())
        .and_modify(|p| *p = format!("{p}; {problem}"))
        .or_insert(problem);
}

/// The rebuilt side answers a check that only failed because it was behind.
pub(super) fn side_rebuilt(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut found = Findings::read(j, pool)?;
    let behind = |p: &String| p.ends_with(super::ssd_tier::SIDE_BEHIND);
    if found.problems.get(area).is_some_and(behind) {
        found.problems.remove(area);
        found.save(j, pool)?;
    }
    Ok(())
}

/// Names unreadable files on the pool page instead of failing.
pub(super) fn keep_problem(
    j: &Journal,
    home: &super::damage::Home,
    read: Result<()>,
) -> Result<()> {
    if !matches!(&read, Err(e) if e.0 == "smart-record-invalid") {
        return read;
    }
    let mut found = Findings::read(j, home.pool)?;
    note(&mut found.problems, home.layout, home.area, read);
    found.save(j, home.pool)
}

fn check_fast_mirror(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    mirror: &super::ssd_tier::FastMirrorRecord,
    cause: Cause,
) -> Result<super::writers::recent::ErrorCounts> {
    goes_on(pool)?;
    let journal = Journal::pin(mount.clone(), false)?;
    super::ssd_tier::check_fast_mirror(pool, mirror, layout, &journal, cause == Cause::Planned)
}

/// A folder that needed a disk may do without it since its check has passed.
fn leave_out_behind(mount: &IntentMount, pool: &str) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, "smart-pool-activate")?;
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    if s.has_other_job(pool)? {
        return Ok(());
    }
    let layout = s.verified_layout(pool)?;
    for home in super::absence::to_seal(&s.journal, pool, &layout)? {
        drop(s);
        s = match close_shares(mount, pool, &home) {
            Ok((s, _)) => s,
            Err(e) => {
                super::absence::seal_later(pool, &home);
                return Err(e);
            }
        };
    }
    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    let layout = s.verified_layout(pool)?;
    if !s.has_other_job(pool)? && super::absence::record_behind(&s.journal, pool, &layout)? {
        // Samba finishes the writes it already accepted, and they need the
        // store.
        let lost = super::absence::incident(&s.journal, pool)?;
        drop(s);
        super::absence::isolate(&Journal::pin(mount.clone(), false)?, pool, &lost)?;
        Store::open_wait(mount.clone(), STORE_WAIT)?.activate(pool, false)?;
    }
    Ok(())
}

/// A full check needs every slot. Refuse before closing shares or starting
/// a check that would try to read a deliberately absent integrity mapping.
pub(super) fn checkable_set<'a>(
    layout: &'a Layout,
    home_id: &str,
) -> Result<&'a super::records::ParitySet> {
    let set = layout
        .parity_sets
        .iter()
        .find(|ps| ps.home_id == home_id)
        .ok_or_else(|| invalid("unknown parity set"))?;
    require(
        set.absent().is_empty() && !layout.home_stored_on(&set.fs_uuid, |m| layout.lost(m)),
        "A disk is missing. Reconnect or replace it, then check again.",
    )?;
    Ok(set)
}

/// Closes the shares of one parity set before its check. Samba finishes the
/// writes it already accepted, and they need the store.
fn close_shares(mount: &IntentMount, id: &str, home_id: &str) -> Result<(Store, Box<Layout>)> {
    for _ in 0..5 {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        require(
            !super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        let layout = s.verified_layout(id)?;
        let set = checkable_set(&layout, home_id)?;
        let writers = super::writers::cohort::Cohort::lookup_home(id, &set.fs_uuid);
        require(
            !writers.as_ref().is_some_and(|c| c.hosts_workloads()),
            "not checked, apps or VMs keep data here. Pause their storage, then check again",
        )?;
        let mut open = false;
        for f in layout.folders.iter().filter(|f| f.area == set.fs_uuid) {
            open |= super::readiness::published(&f.id)?;
        }
        if writers.is_none() || !open {
            return Ok((s, layout));
        }
        drop(s);
        super::readiness::stop_area_folders(id, &set.fs_uuid)?;
    }
    Err(unavailable("not checked, its shares did not close"))
}

/// Reads the last commit of a set whose disks were brought together. If disks
/// that were lost first miss a part of it, the set opens without them.
pub(super) fn read_newest(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    set: &super::records::ParitySet,
) -> Result<()> {
    let journal = Journal::pin(mount.clone(), false)?;
    let read = super::parity::session::read_newest(&journal, pool, layout, set);
    if !super::parity::session::refused(&journal, pool, &set.home_id)?.is_empty() {
        Store::open_wait(mount.clone(), STORE_WAIT)?.activate(pool, false)?;
    }
    read
}

/// Lets people go on saving during the check when the set is healthy.
pub(super) fn begin_in_use(
    mount: &IntentMount,
    id: &str,
    home_id: &str,
) -> Result<Option<Box<Layout>>> {
    let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    let layout = s.verified_layout(id)?;
    let set = checkable_set(&layout, home_id)?;
    s.check_parity_admitted(id, home_id)?;
    // Damaged files are looked up while nobody saves.
    let ready = super::linux::mounted(&super::parity::mount_path(id, home_id), &set.fs_uuid, 5)?
        && !super::parity::rebuild::needs_closed_check(&s.journal, id, set)?
        && super::parity::session::begin_in_use(&s.journal, id, set)?;
    Ok(ready.then_some(layout))
}

// Caller holds the pool lease.
pub(super) fn check_parity_set(
    mount: &IntentMount,
    id: &str,
    home_id: &str,
    digest: &str,
    cause: Cause,
) -> Result<u64> {
    goes_on(id)?;
    if super::parity::session::unread(id, home_id) {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let layout = s.verified_layout(id)?;
        drop(s);
        let set = checkable_set(&layout, home_id)?;
        read_newest(mount, id, &layout, set)?;
    }
    let in_use = begin_in_use(mount, id, home_id)?;
    let (s, layout) = match in_use {
        Some(layout) => (None, layout),
        None => {
            let (s, layout) = close_shares(mount, id, home_id)?;
            (Some(s), layout)
        }
    };
    let set = layout
        .parity_sets
        .iter()
        .find(|ps| ps.home_id == home_id)
        .ok_or_else(|| invalid("unknown parity set"))?
        .clone();
    let cache = layout
        .cache_attachments
        .iter()
        .find(|ca| ca.home_id == home_id);
    let journal = Journal::pin(mount.clone(), false)?;
    let mut generation = if let Some(mut s) = s {
        // Check parity admission BEFORE starting scrub!
        s.check_parity_admitted(id, home_id)?;
        require(
            super::linux::mounted(&super::parity::mount_path(id, home_id), &set.fs_uuid, 5)?,
            "not checked, this storage is offline",
        )?;
        if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &set.fs_uuid) {
            require(c.close_admission()?, "parity writer still executing")?;
            c.retire(&mut s)?;
        }
        // The check fails when a program goes on saving meanwhile.
        let root = super::parity::mount_path(id, home_id);
        if let Err(e) = super::linux::command("mount", &["-o", "remount,ro", &root]) {
            super::readiness::require_closed(id, &layout, Some(&set.fs_uuid))?;
            return Err(e);
        }
        remount_for_check(&mut s, id, &layout, &set)?;
        // Persist unresolved scrub marker BEFORE starting so any crash/interruption
        // retains the fence across restart until a verified clean scrub completes.
        // The Store lock ends here, before the long md check and btrfs scrub.
        Some(super::parity::session::begin(&journal, id, &set)?)
    } else {
        None
    };

    if generation.is_some() {
        match super::parity::restore_bitmap(id, &set) {
            Ok(false) => {}
            // Until now the set counted as unhealthy.
            Ok(true) => generation = Some(super::parity::session::begin(&journal, id, &set)?),
            Err(e) => {
                super::parity::session::fence_for_check(&journal, id, &set)?;
                return Err(e);
            }
        }
        // The files can be read while the check runs.
        super::readiness::schedule_refresh(mount, true);
    }
    let repaired = cause == Cause::Stop
        && match super::parity::session::repair_marked(&journal, id, &set, &layout.members) {
            Ok(repaired) => repaired,
            Err(e) => {
                super::parity::session::fence_for_check(&journal, id, &set)?;
                return Err(e);
            }
        };
    let md_res = if repaired {
        Ok(None)
    } else {
        super::parity::reshape::live::drop_copy(mount, id, &layout, &set)?;
        super::parity::session::check(&journal, id, &set, cache, cause == Cause::Planned).map(Some)
    };
    let wrong =
        |proof: &super::parity::ScrubProof| proof.mismatch_cnt > 0 && !proof.degraded_during_check;
    if generation.is_none() && matches!(&md_res, Ok(Some(proof)) if wrong(proof)) {
        super::parity::session::fence_for_check(&journal, id, &set)?;
        return check_parity_set(mount, id, home_id, digest, Cause::Asked);
    }
    let mut scrubbed = None;
    let md_res = match md_res {
        Ok(Some(proof)) if wrong(&proof) => {
            match super::parity::rebuild::match_parity(&journal, id, &layout, &set, cache) {
                Ok(Some((proof, status))) => {
                    scrubbed = Some(status);
                    Ok(Some(proof))
                }
                Ok(None) => Ok(Some(proof)),
                Err(e) => Err(e),
            }
        }
        other => other,
    };
    // What the check itself found counts first.
    let settled = match generation {
        None => super::parity::session::settle(mount, id, &set),
        Some(_) => Ok(()),
    };
    if generation.is_none() && super::writers::cohort::stopping() {
        // The stop closes the set itself.
        return Err(unavailable("the server stopped during the check"));
    }
    let mut damage_reason: Option<String> = None;
    let mut incomplete_reason: Option<String> = None;
    let mismatch_cnt: u64;
    match md_res {
        // Nothing but the marked areas was in doubt.
        Ok(None) => mismatch_cnt = 0,
        Ok(Some(proof)) => {
            mismatch_cnt = proof.mismatch_cnt;
            if !proof.repaired.is_empty() {
                let repaired = proof.repaired.iter();
                let seen = repaired.map(|(member, blocks)| (member.clone(), (*blocks, 0)));
                keep_errors(&journal, id, seen.collect(), &[])?;
            }
            if proof.mismatch_cnt > 0 {
                damage_reason = Some(format!(
                    "md parity check reported {} mismatched sectors",
                    proof.mismatch_cnt
                ));
            } else if proof.degraded_during_check {
                damage_reason = Some("md array became degraded during parity check".into());
            } else if let Err(e) = super::parity::verify_scrub_completion(&proof) {
                // Incomplete/interrupted/stalled/gap-affected scrub MUST NEVER return clean!
                incomplete_reason = Some(format!(
                    "{e} (started={}, done={}, interrupted={}, log_gap={}, idle={}, last_action={})",
                    proof.started_after_observer,
                    proof.done_after_start,
                    proof.interrupted_line_seen,
                    proof.log_gap_detected,
                    proof.drained_idle,
                    proof.last_sync_action
                ));
            }
        }
        Err(e) => {
            // Never discard withdrawal errors; verify ro/unmounted before failing.
            super::parity::session::fence(&journal, id, &set)?;
            return Err(e);
        }
    }
    if damage_reason.is_none() {
        settled?;
    }
    if !repaired && damage_reason.is_none() && incomplete_reason.is_none() {
        super::pause("parity-after-md-proof");
        let dir = super::parity::mount_path(id, home_id);
        let read = || match (scrubbed, generation) {
            (Some(status), _) => Ok(status),
            (None, None) => {
                let _pace = super::scrub_pace::watch(id, &dir, &set.fs_uuid).ok();
                super::linux::scrub_status(&dir, true)
            }
            (None, Some(_)) => super::damage::read_closed(&journal, id, &set.fs_uuid, &dir),
        };
        match super::parity::check_source(id, &set, cache).and_then(|()| read()) {
            Ok(status) if super::linux::clean_scrub(&status) => {
                if let Err(e) = super::parity::rebuild::forget_damage(&journal, id, &set) {
                    incomplete_reason = Some(e.to_string());
                }
            }
            Ok(_) if generation.is_none() => {
                super::parity::session::fence_for_check(&journal, id, &set)?;
                return check_parity_set(mount, id, home_id, digest, Cause::Asked);
            }
            Ok(status) => {
                match super::parity::rebuild::name_damage(&journal, id, &layout, &set, &status) {
                    Ok(why) => damage_reason = why,
                    Err(e) if super::writers::cohort::ended_by_stop() => {
                        incomplete_reason = Some(e.to_string());
                    }
                    Err(e) => damage_reason = Some(e.1),
                }
            }
            // Only a scrub that reached its end can prove damage.
            Err(e) => incomplete_reason = Some(e.to_string()),
        }
    }
    if incomplete_reason.is_some() && super::writers::cohort::ended_by_stop() {
        // The next start checks again.
        if generation.is_some() {
            super::parity::session::fence(&journal, id, &set)?;
        }
        return Err(unavailable("the server stopped during the check"));
    }
    if let Some(reason) = damage_reason {
        // Verify mount is RO/unmounted AND durably persist Frozen without suppressing errors.
        super::parity::session::fence(&journal, id, &set)?;
        let mut st = if generation.is_some() {
            Store::open_wait(mount.clone(), STORE_WAIT)?
        } else {
            let (mut s, _) = close_shares(mount, id, home_id)?;
            if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &set.fs_uuid) {
                require(c.close_admission()?, "parity writer still executing")?;
                c.retire(&mut s)?;
            }
            s
        };
        let cur_layout = st.verified_layout(id)?;
        let cur_h = st.history(id)?;
        let cur_tip = cur_h
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing pool head while freezing parity set"))?;
        let mut frozen = (*cur_layout).clone();
        if let Some(ps) = frozen
            .parity_sets
            .iter_mut()
            .find(|ps| ps.home_id == home_id)
        {
            ps.state = super::records::ParitySetState::Frozen;
        }
        let disks = frozen
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        st.commit(
            id,
            Some(&cur_tip),
            enzimos_server_protocol::SmartOperation::SmartPoolScrub,
            digest,
            &frozen,
            &disks,
        )?;
        drop(disks);
        // The other folders stay open under the new revision.
        if let Err(e) = st.advance_live(&cur_tip) {
            tracing::warn!(pool = id, %e, "open folders not moved to the new revision");
        }
        drop(st);
        set_problem(&journal, id, &layout, &set.fs_uuid, &reason)?;
        return Err(invalid(format!(
            "parity set damage detected ({reason}); set frozen read-only"
        )));
    }
    let Some(generation) = generation else {
        // Nothing was closed. What the check didn't finish is no fault.
        return match incomplete_reason {
            Some(reason) => Err(unavailable(format!(
                "parity set scrub incomplete ({reason})"
            ))),
            None => {
                super::parity::session::require_in_use(&journal, id, &set).map(|()| mismatch_cnt)
            }
        };
    };
    if let Some(reason) = incomplete_reason {
        // Retain unresolved scrub marker and withdraw writable mount.
        super::parity::session::fence(&journal, id, &set)?;
        return Err(unavailable(format!(
            "parity set scrub incomplete ({reason}); writable mount withdrawn"
        )));
    }
    let finalize_res: Result<()> = (|| {
        let home = super::damage::Home {
            pool: id,
            area: &set.fs_uuid,
            layout: &layout,
            root: &super::parity::mount_path(id, home_id),
        };
        let unchecked = home.if_unproven(&journal)?;
        // Another disk can disturb the records of the pool for a while. Repeat
        // the read without holding the storage lock so other folders, saves,
        // and the page are not held up.
        let st = wait_for_records(
            || super::parity::protected_now(id, &set).is_ok(),
            || {
                let mut journal = Journal::pin(mount.clone(), false)?;
                journal.review = true;
                Store::load(journal)?.records_readable(id)
            },
            || {
                let st = Store::open_wait(mount.clone(), STORE_WAIT)?;
                // Re-check parity admission under Store BEFORE remounting rw!
                st.check_parity_admitted(id, home_id)?;
                // Other homes keep changing. This one has to be exactly as it was.
                let cur_layout = st.verified_layout(id)?;
                require(
                    cur_layout
                        .cache_attachments
                        .iter()
                        .find(|ca| ca.home_id == home_id)
                        == cache,
                    "parity set cache changed during scrub; refusing rw return",
                )?;
                let cur_set = cur_layout
                    .parity_sets
                    .iter()
                    .find(|ps| {
                        ps.home_id == home_id && ps.state == super::records::ParitySetState::Ready
                    })
                    .ok_or_else(|| {
                        invalid("parity set no longer Ready during scrub finalization")
                    })?;
                require(
                    cur_set == &set,
                    "parity set definition changed during scrub; refusing rw return",
                )?;
                st.check_home_loss(id, &cur_layout, &set.fs_uuid)?;
                require(
                    super::linux::mounted(home.root, home.area, 5)?,
                    "this storage went offline during the check",
                )?;
                Ok(st)
            },
        )?;
        super::damage::keep_unchecked(&st.journal, id, home.area, unchecked)?;
        super::parity::session::finish(&st.journal, id, &set, generation, cache, || {
            super::parity::restore(id, &set)?;
            Ok(())
        })
    })();
    if let Err(e) = finalize_res {
        super::parity::session::fence(&journal, id, &set)?;
        return Err(e);
    }
    Ok(mismatch_cnt)
}

fn wait_for_records<T>(
    still_protected: impl Fn() -> bool,
    mut probe: impl FnMut() -> Result<()>,
    mut acquire: impl FnMut() -> Result<T>,
) -> Result<T> {
    use std::time::Instant;
    let go_on = || !super::writers::cohort::stopping() && still_protected();
    let next =
        |since: Instant| super::writers::permits::next_check(since.elapsed()).filter(|_| go_on());
    let mut since = Instant::now();
    let mut waited = false;
    loop {
        if let Err(e) = probe() {
            if let Some(delay) = next(since) {
                std::thread::sleep(delay);
                continue;
            }
            if !go_on() {
                return Err(e);
            }
        }
        let start = Instant::now();
        let e = match acquire() {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        // Waiting for the storage lock can use up all the time. The check took
        // hours, so one slow answer after that must not end it.
        if !waited && super::writers::permits::next_check(start.elapsed()).is_none() {
            waited = true;
            since = Instant::now();
        }
        std::thread::sleep(next(since).ok_or(e)?);
    }
}

#[test]
fn waiting_for_pool_records_repeats_without_the_storage_lock() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::fixture(dir.path(), true).unwrap());
    let other = std::fs::File::open(dir.path()).unwrap();
    let mut probes = 0;
    let mut acquires = 0;
    let st = wait_for_records(
        || true,
        || {
            probes += 1;
            other.try_lock().unwrap();
            other.unlock().unwrap();
            if probes < 2 {
                return Err(unavailable("record read failed"));
            }
            Ok(())
        },
        || {
            acquires += 1;
            if acquires == 1 {
                return Err(super::parity::slow());
            }
            Store::fixture(dir.path(), false)
        },
    )
    .unwrap();
    assert_eq!((probes, acquires), (3, 2));
    assert!(other.try_lock().is_err());
    drop(st);
}
