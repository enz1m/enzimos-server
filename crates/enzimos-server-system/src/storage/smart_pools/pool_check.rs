//! Checks everything a pool stores: parity sets, FastMirrors and areas. A
//! check that leaves something out never counts as completed.
use super::media::RecordDisk;
use super::records::{ParitySetState, digest as hash, encode};
use super::store::IntentMount;
use super::{Layout, Result, Store, invalid, require, unavailable};
use std::time::Duration;

/// Giving up on a busy store wastes hours of checking and leaves parity
/// storage read-only, so outlast long changes to other pools.
const STORE_WAIT: Duration = Duration::from_secs(15 * 60);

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
    let mut store = Store::open(mount.clone())?;
    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    let (due, result) = store.maintenance(now)?;
    drop(store);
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
    result
}

/// Returns the names of the folders it checked. Fails when anything was
/// left out or damaged, and names it.
pub(super) fn check_pool(mount: &IntentMount, pool: &str, review: &str) -> Result<Vec<String>> {
    let _lease = super::acquire_pool_lease(pool, "smart-pool-scrub")?;
    let result = check_everything(mount, pool, review);
    if result.is_err() {
        // Also stops a failing scheduled check from starting over at once.
        Store::open_wait(mount.clone(), STORE_WAIT)?.scrub_missed(pool, crate::storage::now())?;
    }
    result
}

fn check_everything(mount: &IntentMount, pool: &str, review: &str) -> Result<Vec<String>> {
    let layout = {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        s.check_pool_admitted(pool)?;
        s.verified_layout(pool)?
    };
    let mut problems = Vec::new();
    for set in &layout.parity_sets {
        let checked = match set.state {
            ParitySetState::Ready => check_parity_set(mount, pool, &set.home_id, review).map(drop),
            _ => Err(invalid("not checked, this storage needs repair first")),
        };
        note(&mut problems, &layout, &set.fs_uuid, checked);
    }
    for mirror in &layout.fast_mirrors {
        let checked = check_fast_mirror(mount, pool, mirror);
        note(&mut problems, &layout, &mirror.fs_uuid, checked);
    }
    let mut scrubbed = std::collections::BTreeSet::new();
    for area in &layout.areas {
        // Homes grow while people save.
        let checked = Store::open_wait(mount.clone(), STORE_WAIT)
            .and_then(|s| super::activation::writable(pool, &*s.verified_layout(pool)?))
            .and_then(|()| super::linux::scrub(&super::activation::path(pool, &area.fs_uuid)));
        note(&mut problems, &layout, &area.fs_uuid, checked);
        scrubbed.insert(area.fs_uuid.clone());
    }
    require(
        problems.is_empty(),
        &format!(
            "The check did not pass for all files. {}. Everything else was checked and is fine",
            problems.join("; ")
        ),
    )?;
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

fn note(problems: &mut Vec<String>, layout: &Layout, area: &str, checked: Result<()>) {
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
    problems.push(format!("{what}: {e}"));
}

fn check_fast_mirror(
    mount: &IntentMount,
    pool: &str,
    mirror: &super::ssd_tier::FastMirrorRecord,
) -> Result<()> {
    let journal = super::journal::Journal::pin(mount.clone(), false)?;
    super::ssd_tier::check_fast_mirror(pool, mirror, &journal)
}

/// Closes the shares of one parity set before its check. Samba finishes the
/// writes it already accepted, and they need the store.
fn close_shares(mount: &IntentMount, id: &str, home_id: &str) -> Result<(Store, Box<Layout>)> {
    for _ in 0..5 {
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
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

/// Checks one parity set and lets saving resume. The caller holds the pool's
/// lease. Returns md's mismatch count.
pub(super) fn check_parity_set(
    mount: &IntentMount,
    id: &str,
    home_id: &str,
    digest: &str,
) -> Result<u64> {
    let (mut s, layout) = close_shares(mount, id, home_id)?;
    let set = layout
        .parity_sets
        .iter()
        .find(|ps| ps.home_id == home_id)
        .ok_or_else(|| invalid("unknown parity set"))?
        .clone();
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
    let cache = layout
        .cache_attachments
        .iter()
        .find(|ca| ca.home_id == home_id);
    let journal = super::journal::Journal::pin(mount.clone(), false)?;
    let generation = super::parity::session::begin(&journal, id, &set)?;
    // Release Store lock before long md check + btrfs scrub while holding `_lease`.
    drop(s);

    let md_res = super::parity::session::check(id, &set, cache);
    let mut damage_reason: Option<String> = None;
    let mut incomplete_reason: Option<String> = None;
    let mismatch_cnt: u64;
    match md_res {
        Ok(proof) => {
            mismatch_cnt = proof.mismatch_cnt;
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
    if damage_reason.is_none() && incomplete_reason.is_none() {
        super::pause("parity-after-md-proof");
        let dir = super::parity::mount_path(id, home_id);
        let scrub_args = ["scrub", "start", "-B", "-r", &dir];
        if let Err(e) = super::parity::check_source(id, &set, cache)
            .and_then(|()| super::linux::command("btrfs", &scrub_args).map(|_| ()))
        {
            damage_reason = Some(format!("btrfs scrub failed: {e}"));
        } else {
            match super::linux::command("btrfs", &["scrub", "status", &dir]) {
                Ok(status) => {
                    if !super::linux::clean_scrub(&status) {
                        damage_reason = Some("parity set btrfs scrub found errors".into());
                    }
                }
                Err(e) => {
                    damage_reason = Some(format!("btrfs scrub status unreadable: {e}"));
                }
            }
        }
    }
    if let Some(reason) = damage_reason {
        // Verify mount is RO/unmounted AND durably persist Frozen without suppressing errors.
        super::parity::session::fence(&journal, id, &set)?;
        let mut st = Store::open_wait(mount.clone(), STORE_WAIT)?;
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
