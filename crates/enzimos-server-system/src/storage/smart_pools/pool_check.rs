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
use std::time::Duration;

/// Giving up on a busy store wastes hours of checking and leaves parity
/// storage read-only, so outlast long changes to other pools.
pub(super) const STORE_WAIT: Duration = Duration::from_secs(15 * 60);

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
    if let Err(e) = super::disk_move::resume_all(mount) {
        tracing::warn!(%e, "interrupted disk changes deferred");
    }
    let (due, unseen, stopped, full, result) = {
        let mut s = Store::open(mount.clone())?;
        require(
            !super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        let (due, unseen, result) = s.maintenance(now)?;
        let mut stopped = s.enrolled_pools()?;
        let mut full = stopped.clone();
        full.retain(|pool| !due.contains(pool) && super::compact::due(&s, pool).unwrap_or(false));
        stopped.retain(|pool| {
            !due.contains(pool)
                && !super::pool_busy(pool)
                && interrupted(&s, pool).unwrap_or_else(|e| {
                    tracing::warn!(pool, %e, "interrupted parity check deferred");
                    false
                })
        });
        (due, unseen, stopped, full, result)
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
    for pool in due {
        let review = hash(&encode(&(&pool, now))?);
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-check".into())
            .spawn(move || {
                if let Err(e) = check_pool(&mount, &pool, &review) {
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
    let layout = s.verified_layout(pool)?;
    // Until editing is restored the other folders would wait for this check too.
    if layout.has_active_writers() && super::writers::cohort::Cohort::lookup_all(pool).is_empty() {
        return Ok(false);
    }
    Ok(
        super::parity::reshape::pending_job(&s.journal, pool)?.is_none()
            && super::parity::rebuild::current(&s.journal, pool, &layout)?.is_none()
            && layout
                .parity_sets
                .iter()
                .any(|set| waits(pool, &layout, set)),
    )
}

fn waits(pool: &str, layout: &Layout, set: &super::records::ParitySet) -> bool {
    set.state == ParitySetState::Ready
        && !layout.home_degraded(&set.fs_uuid)
        && super::parity::session::interrupted(pool, &set.home_id)
}

/// Checks the parity sets that can't be saved to since the server stopped.
/// Their folders would stay read-only until someone starts a check.
fn check_interrupted(mount: &IntentMount, pool: &str, now: i64) -> Result<()> {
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
        .filter(|set| waits(pool, &layout, set))
    {
        let checked = check_parity_set(mount, pool, &set.home_id, &review).map(drop);
        if checked.is_err()
            && (waits(pool, &layout, set) || super::writers::cohort::ended_by_stop())
        {
            // It did not start or was cut off, so it is tried again.
            return checked;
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

/// What the last check of a pool means for its owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Findings {
    /// Why an area did not pass, or the whole check under an empty key.
    problems: BTreeMap<String, String>,
    /// Damaged blocks of each member, repaired from the other disks.
    repaired: BTreeMap<String, u64>,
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
        j.replace(&Self::path(pool), self)
    }
}

fn summary(problems: &BTreeMap<String, String>) -> Option<String> {
    if problems.is_empty() {
        return None;
    }
    Some(problems.get("").cloned().unwrap_or_else(|| {
        let all: Vec<&str> = problems.values().map(String::as_str).collect();
        format!(
            "The check did not pass for all files. {}. Everything else was checked and is fine",
            all.join("; ")
        )
    }))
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
    if found == Findings::default() {
        return Ok(None);
    }
    let disks: Vec<Value> = layout
        .members
        .iter()
        .filter_map(|m| {
            let blocks = found.repaired.get(&m.records_guid)?;
            Some(json!({"model": m.disk.model, "serial": m.disk.serial, "blocks": blocks}))
        })
        .collect();
    let areas: Vec<&String> = found.problems.keys().filter(|a| !a.is_empty()).collect();
    Ok(Some(json!({
        "problem": summary(&found.problems),
        "areas": areas,
        "repaired": disks,
    })))
}

/// Returns the names of the folders it checked. Fails when anything was
/// left out or damaged, and names it.
pub(super) fn check_pool(mount: &IntentMount, pool: &str, review: &str) -> Result<Vec<String>> {
    let _lease = super::acquire_pool_lease(pool, "smart-pool-scrub")?;
    let journal = Journal::pin(mount.clone(), false)?;
    let before = Findings::read(&journal, pool)?;
    let mut problems = BTreeMap::new();
    let result = check_everything(mount, pool, review, &mut problems);
    if result.is_err() && super::writers::cohort::ended_by_stop() {
        // Says nothing about the disks. The next start checks again.
        return result;
    }
    if let Err(e) = &result
        && problems.is_empty()
    {
        problems.insert(String::new(), e.1.clone());
    }
    let mut found = Findings::read(&journal, pool)?;
    found.problems = problems;
    if result.is_ok() && found.repaired == before.repaired {
        found.repaired.clear();
    }
    found.save(&journal, pool)?;
    if result.is_err() {
        // Also stops a failing scheduled check from starting over at once.
        Store::open_wait(mount.clone(), STORE_WAIT)?.scrub_missed(pool, crate::storage::now())?;
    }
    result
}

fn check_everything(
    mount: &IntentMount,
    pool: &str,
    review: &str,
    problems: &mut BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let layout = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        s.check_pool_admitted(pool)?;
        s.verified_layout(pool)?
    };
    let mut damaged = BTreeSet::new();
    for area in &layout.local.damaged {
        let checked = check_damaged(mount, pool, area);
        if checked.is_err() {
            damaged.insert(area.clone());
        }
        note(problems, &layout, area, checked);
    }
    for set in layout
        .parity_sets
        .iter()
        .filter(|s| !damaged.contains(&s.fs_uuid))
    {
        let checked = match set.state {
            ParitySetState::Ready if set.absent().is_empty() => {
                check_parity_set(mount, pool, &set.home_id, review).map(drop)
            }
            _ => Err(invalid("not checked, this storage needs repair first")),
        };
        note(problems, &layout, &set.fs_uuid, checked);
    }
    for mirror in layout
        .fast_mirrors
        .iter()
        .filter(|m| !damaged.contains(&m.fs_uuid))
    {
        let checked = check_fast_mirror(mount, pool, mirror);
        note(problems, &layout, &mirror.fs_uuid, checked);
    }
    let mut scrubbed = BTreeSet::new();
    for area in layout
        .areas
        .iter()
        .filter(|a| !layout.local.damaged.contains(&a.fs_uuid))
    {
        // Homes grow while people save.
        let checked = Store::open_wait(mount.clone(), STORE_WAIT)
            .and_then(|s| {
                super::activation::home_writable(pool, &*s.verified_layout(pool)?, &area.fs_uuid)
            })
            .and_then(|()| super::linux::scrub(&super::activation::path(pool, &area.fs_uuid)));
        note(problems, &layout, &area.fs_uuid, checked);
        scrubbed.insert(area.fs_uuid.clone());
    }
    scrubbed.extend(layout.local.damaged.iter().cloned());
    if let Some(problem) = summary(problems) {
        return Err(invalid(problem));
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
    Ok(layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none())
        .map(|f| f.name.clone())
        .collect())
}

/// Checks a home that Linux stopped writing to after a file system error. Only
/// a clean result lets anyone save there again.
fn check_damaged(mount: &IntentMount, pool: &str, area: &str) -> Result<()> {
    use super::linux::command;
    let unmount = |s: &Store| -> Result<()> {
        let layout = s.verified_layout(pool)?;
        let root = super::writers::home_mount_path(pool, &layout, area)?;
        super::writers::cohort::fence_home(pool, area);
        super::readiness::stop_area_folders(pool, area)?;
        super::readiness::detach_area_folders(&layout, area)?;
        super::guard::verified_unmount(&root, area)
    };
    let dev = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let layout = s.verified_layout(pool)?;
        let root = super::writers::home_mount_path(pool, &layout, area)?;
        let args = ["-rn", "-o", "SOURCE", "--mountpoint", &root];
        let dev = command("findmnt", &args)?.trim().to_owned();
        unmount(&s)?;
        dev
    };
    let consistent = command("btrfs", &["check", "--readonly", &dev]);
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    if consistent.is_err() {
        s.activate(pool, false)?;
        return Err(invalid("its file system is damaged"));
    }
    let layout = s.verified_layout(pool)?;
    let root = super::writers::home_mount_path(pool, &layout, area)?;
    if layout.fast_mirrors.iter().any(|f| f.fs_uuid == area) {
        // Only one side is open. Both have to take part in the first write.
        super::damage::clear(&s.journal, pool, area)?;
        s.activate(pool, false)?;
        return command("btrfs", &["device", "stats", "-z", &root]).map(drop);
    }
    // The errors counted so far belong to the problem being checked. The mount
    // also finishes what was saved last, which a read-only one can't.
    let options = "rw,nodev,nosuid,noexec,subvolid=5";
    // Behind a cache, the disk alone lacks what only the cache holds.
    let cached = super::writers::cache_attachment_for_home(&layout, area).is_some();
    if let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == area && !cached) {
        super::activation::probe(pool, &layout, a)?.mount(options, &root)?;
    } else {
        command("mount", &["-t", "btrfs", "-o", options, &dev, &root])?;
    }
    let reset = command("btrfs", &["device", "stats", "-z", &root])
        .and_then(|_| command("btrfs", &["filesystem", "sync", &root]));
    super::guard::verified_unmount(&root, area)?;
    s.activate(pool, false)?;
    reset?;
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        // The full check that follows keeps it read-only until it is done.
        super::parity::session::fence(&s.journal, pool, set)?;
    } else {
        drop(s);
        command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
        let status = command("btrfs", &["scrub", "status", &root])?;
        require(
            super::linux::clean_scrub(&status),
            "damaged files were found",
        )?;
        s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    }
    unmount(&s)?;
    super::damage::clear(&s.journal, pool, area)?;
    s.activate(pool, false)?;
    if s.verified_layout(pool)?.unverified_homes().contains(area) {
        s.verify_returned(pool, area)?;
    }
    Ok(())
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
    let problem = format!("{what}: {e}");
    problems
        .entry(area.to_owned())
        .and_modify(|p| *p = format!("{p}; {problem}"))
        .or_insert(problem);
}

fn check_fast_mirror(
    mount: &IntentMount,
    pool: &str,
    mirror: &super::ssd_tier::FastMirrorRecord,
) -> Result<()> {
    let journal = Journal::pin(mount.clone(), false)?;
    super::ssd_tier::check_fast_mirror(pool, mirror, &journal)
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
        let set = layout
            .parity_sets
            .iter()
            .find(|ps| ps.home_id == home_id)
            .ok_or_else(|| invalid("unknown parity set"))?;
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

/// Lets people go on saving during the check when the set is healthy.
fn begin_in_use(mount: &IntentMount, id: &str, home_id: &str) -> Result<Option<Box<Layout>>> {
    let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    let layout = s.verified_layout(id)?;
    let set = layout
        .parity_sets
        .iter()
        .find(|ps| ps.home_id == home_id)
        .ok_or_else(|| invalid("unknown parity set"))?;
    s.check_parity_admitted(id, home_id)?;
    let ready = super::linux::mounted(&super::parity::mount_path(id, home_id), &set.fs_uuid, 5)?
        && super::parity::session::begin_in_use(&s.journal, id, set)?;
    Ok(ready.then_some(layout))
}

/// Checks one parity set. A healthy one stays in use, any other can be saved
/// to again afterwards. The caller holds the pool's lease. Returns md's
/// mismatch count.
pub(super) fn check_parity_set(
    mount: &IntentMount,
    id: &str,
    home_id: &str,
    digest: &str,
) -> Result<u64> {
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
    let generation = if let Some(mut s) = s {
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
        // Persist unresolved scrub marker BEFORE starting so any crash/interruption
        // retains the fence across restart until a verified clean scrub completes.
        // The Store lock ends here, before the long md check and btrfs scrub.
        Some(super::parity::session::begin(&journal, id, &set)?)
    } else {
        None
    };

    let md_res = super::parity::session::check(id, &set, cache);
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
        Ok(proof) => {
            mismatch_cnt = proof.mismatch_cnt;
            if !proof.repaired.is_empty() {
                let mut found = Findings::read(&journal, id)?;
                for (member, blocks) in &proof.repaired {
                    *found.repaired.entry(member.clone()).or_default() += blocks;
                }
                found.save(&journal, id)?;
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
    if damage_reason.is_none() && incomplete_reason.is_none() {
        super::pause("parity-after-md-proof");
        let dir = super::parity::mount_path(id, home_id);
        match super::parity::check_source(id, &set, cache)
            .and_then(|()| super::linux::scrub_status(&dir, true))
        {
            Ok(status) if super::linux::clean_scrub(&status) => {}
            Ok(_) => damage_reason = Some("parity set btrfs scrub found errors".into()),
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
        return Err(invalid(format!(
            "parity set damage detected ({reason}); set frozen read-only"
        )));
    }
    let Some(generation) = generation else {
        // Nothing was closed. What the check didn't finish is no fault.
        return match incomplete_reason {
            Some(reason) => Err(invalid(format!("parity set scrub incomplete ({reason})"))),
            None => {
                super::parity::session::require_in_use(&journal, id, &set).map(|()| mismatch_cnt)
            }
        };
    };
    if let Some(reason) = incomplete_reason {
        // Retain unresolved scrub marker and withdraw writable mount.
        super::parity::session::fence(&journal, id, &set)?;
        return Err(invalid(format!(
            "parity set scrub incomplete ({reason}); writable mount withdrawn"
        )));
    }
    let finalize_res: Result<()> = (|| {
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
            .find(|ps| ps.home_id == home_id && ps.state == super::records::ParitySetState::Ready)
            .ok_or_else(|| invalid("parity set no longer Ready during scrub finalization"))?;
        require(
            cur_set == &set,
            "parity set definition changed during scrub; refusing rw return",
        )?;
        st.check_loss(id)?;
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
