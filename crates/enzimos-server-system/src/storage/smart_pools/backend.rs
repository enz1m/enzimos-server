//! Optional system-service providers. Configuration comes only from the
//! service's argument vector. Pool requests cannot select an intent mount.
pub(crate) mod rewrite;
pub const WRITERS_ACTIVE_REFUSAL: &str = "App or VM storage is currently writable on this pool. Pause app or VM storage first, then try again.";
const EDITORS_ACTIVE_REFUSAL: &str =
    "Someone can edit files in this pool. Share its folders as view only, then try again.";
const FILLING_REFUSAL: &str = "A folder is still coming back from a backup into this pool. Wait until that is done, or finish without it on the Backups page.";
const BOTH_ACTIVE_REFUSAL: &str = "App or VM storage is currently writable on this pool, and someone can edit files in it. Pause app or VM storage and share its folders as view only, then try again.";

/// Names everything that keeps the pool open for writing.
pub(super) fn writers_refusal(pool: &str) -> &'static str {
    let open = super::writers::cohort::Cohort::lookup_all(pool);
    match (
        open.iter().any(|c| c.hosts_workloads()),
        open.iter().any(|c| c.has_editors()),
    ) {
        (false, false) if open.iter().any(|c| c.is_filling()) => FILLING_REFUSAL,
        (true, true) => BOTH_ACTIVE_REFUSAL,
        (true, false) => WRITERS_ACTIVE_REFUSAL,
        _ => EDITORS_ACTIVE_REFUSAL,
    }
}
use super::{
    IntentMount, MemberState, RecordDisk, Result, Store, invalid, provision::Create, require,
};
use crate::{
    operation::plan_digest,
    provider::{ProgressFn, Provider, Registry, RunFuture},
    query::{Queries, Query},
    storage::{pools::PlannedDisk, state::StateFiles},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn mount(value: &str) -> Result<IntentMount> {
    let (uuid, sub) = value
        .split_once('/')
        .ok_or_else(|| invalid("expected filesystem UUID/subvolume ID"))?;
    let id = sub.parse().map_err(invalid)?;
    require(
        super::records::guid(uuid) && id >= 256,
        "invalid intent mount",
    )?;
    Ok(IntentMount {
        filesystem_uuid: uuid.into(),
        subvolume_id: id,
    })
}

/// Records the rebuilt side of a Fast mirror as part of it. Writers could
/// open during the rebuild, so they are drained, and everything is verified
/// against the pool as it is now.
pub(super) fn cut_over_fast_mirror(
    s: &mut Store,
    id: &str,
    job: &mut super::ssd_tier::FastMirrorReplaceJob,
    digest: &str,
) -> Result<super::Revision> {
    use super::ssd_tier::{self, FastMirrorAuthority, FastMirrorReplaceJob};
    let path = format!("pools/{id}/fast-mirror-replace-job");
    let home_id = job.home_id.clone();
    let ready = |s: &mut Store| match s.reconcile(id)? {
        super::Assembly::Ready { revision, layout } => Ok((revision, *layout)),
        _ => Err(invalid("pool not ready for FastMirror replace cutover")),
    };
    let find = |layout: &super::Layout| {
        layout
            .fast_mirrors
            .iter()
            .find(|f| f.home_id == home_id)
            .cloned()
            .ok_or_else(|| invalid("FastMirror disappeared before cutover"))
    };
    let layout = s.verified_layout(id)?;
    let area = find(&layout)?.fs_uuid;
    super::media::records_take_writes(&layout)?;
    if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &area) {
        require(
            c.close_admission()?,
            "FastMirror writer still executing at cutover",
        )?;
        {
            let _changing = super::access::Changing::begin(id)?;
            s.close_home_folders(id, &area)?;
        }
        c.retire(s)?;
    }
    // The new side stays the only one in use if the other one failed. Its
    // files wait for a full check then.
    let leads = job.leads();
    if leads {
        super::damage::report(&s.journal, id, &area)?;
    }
    // Recorded before the commit, so that a restart can't lose it.
    super::damage::check_again(&s.journal, id, &area)?;
    super::pool_check::side_rebuilt(&s.journal, id, &area)?;
    ssd_tier::forget_slow_disk(id, &home_id, &s.journal)?;
    let (base, layout) = ready(s)?;
    let mut authority = None;
    if leads {
        ssd_tier::take_lead(id, &find(&layout)?, job, &s.journal)?;
    } else {
        job.phase = ssd_tier::FastMirrorReplacePhase::ReadyToCommit;
        job.base_txid = base.txid.clone();
        job.base_generation = base.generation;
        s.journal.replace(&path, &Some(&*job))?;
        authority = ssd_tier::verify_fast_mirror_cutover(id, &find(&layout)?, job, &s.journal)?;
        if job.in_place {
            job.decided = true;
            s.journal.replace(&path, &Some(&*job))?;
        }
    }
    let mut next = layout.clone();
    if let Some(fm) = next.fast_mirrors.iter_mut().find(|f| f.home_id == home_id) {
        super::one_side::note_unchecked(&s.journal, id, fm)?;
        *fm = job.with_new_side(fm);
    }
    let old = find(&layout)?;
    let stripe = old.side(&job.side);
    if !leads
        && !job.in_place
        && stripe.len() > 1
        && matches!(
            ssd_tier::newer_copy(id, &home_id, &[], &s.journal),
            Ok(None)
        )
        && let Err(e) = super::linux::mark_old_stripe(id, &next, &home_id, stripe)
    {
        tracing::warn!(pool = id, %e, "could not mark the old Fast mirror for import");
    }
    let disks = next
        .members
        .iter()
        .cloned()
        .map(RecordDisk::open)
        .collect::<Result<Vec<_>>>()?;
    let r = s.commit(
        id,
        Some(&base),
        enzimos_server_protocol::SmartOperation::SmartPoolDiskReplace,
        digest,
        &next,
        &disks,
    )?;
    if !super::writers::cohort::Cohort::lookup_all(id).is_empty() {
        super::readiness::advance_writers(&base, &r, &next)?;
        super::writers::cohort::Cohort::advance_pool_heads(id, &r);
    }
    if leads {
        super::absence::release(id, &layout, &area)?;
    }
    job.decided = true;
    // Test hook for a crash between the commit and the clean-up.
    super::failpoint("fast-mirror-replace-after-commit-before-auth-clear")?;
    // The job goes last: it lets recovery retry an uncertain removal.
    if authority.is_some() {
        s.journal.replace(
            &ssd_tier::fast_mirror_authority_path(id, &home_id),
            &None::<FastMirrorAuthority>,
        )?;
    }
    if !leads {
        ssd_tier::clear_fast_mirror_authority_latch(id, &home_id);
    }
    s.journal.replace(&path, &None::<FastMirrorReplaceJob>)?;
    if let Some(fm) = next.fast_mirrors.iter().find(|f| f.home_id == home_id) {
        ssd_tier::follow_fast_mirror(id, fm, &s.journal, !leads)?;
    }
    // Folders on other disks were kept read-only until now.
    drop(disks);
    let tidy = |s: &mut Store| -> Result<()> {
        if leads || job.in_place || stripe.len() < 2 || s.has_active_job(id)? {
            return Ok(());
        }
        if ssd_tier::newer_copy(id, &home_id, &[], &s.journal)?.is_some()
            || ssd_tier::stopped_sides(id, &s.journal)?.contains_key(&home_id)
            || ssd_tier::newest_side(id, &old, &s.journal)?.is_some()
            || s.copy_agreed(id, &old, "ssd")?
            || s.copy_agreed(id, &old, "hdd")?
        {
            return Ok(());
        }
        let (head, current) = ready(s)?;
        require(
            head == r
                && current.local.missing.is_empty()
                && !current.local.damaged.contains(&area)
                && job.committed(&current),
            "the rebuilt mirror is not ready",
        )?;
        let plan = super::linux::old_stripe(id, &current, &home_id, stripe)?;
        super::failpoint("before-removing-old-stripe")?;
        super::guard::execute_validated_lv_removals(&current.members, &plan)
    };
    if let Err(e) = tidy(s) {
        tracing::warn!(pool = id, %e, "leaving parts of the old Fast mirror in place");
    }
    // What failed without the new side doesn't count any more.
    super::writers::settled((id.to_owned(), area), false);
    if let Err(e) = s.after_repair(id) {
        tracing::warn!(pool = id, %e, "the folders of a repaired pool");
    }
    super::store::set_cached_pool_pending_job(id, s.has_active_job(id).unwrap_or(false));
    Ok(r)
}

fn pool(params: &Value) -> Result<&str> {
    params["pool"]
        .as_str()
        .filter(|s| crate::operation::valid_id(s))
        .ok_or_else(|| invalid("invalid pool ID"))
}

const CREATING: &str = "A new Protected folder is being prepared in this pool. Wait until that has finished, or choose Stop on the page of this pool first.";

pub(super) struct PendingJobCacheGuard {
    pool: Option<String>,
    mount: IntentMount,
}

impl PendingJobCacheGuard {
    pub(super) fn new(mount: &IntentMount) -> Self {
        Self {
            pool: None,
            mount: mount.clone(),
        }
    }

    pub(super) fn arm(&mut self, pool: &str) {
        self.pool = Some(pool.to_owned());
        super::store::set_cached_pool_pending_job(pool, true);
    }

    pub(super) fn refresh_with(&mut self, store: &Store) {
        if let Some(pool) = self.pool.take() {
            let pending = store.has_active_job(&pool).unwrap_or(true);
            super::store::set_cached_pool_pending_job(&pool, pending);
        }
    }
}

impl Drop for PendingJobCacheGuard {
    fn drop(&mut self) {
        let Some(pool) = self.pool.take() else {
            return;
        };
        let pending = Store::open_wait(self.mount.clone(), std::time::Duration::from_secs(2))
            .and_then(|st| st.has_active_job(&pool))
            .unwrap_or(true);
        super::store::set_cached_pool_pending_job(&pool, pending);
    }
}

pub(super) fn check_autogrow_safety(
    s: &Store,
    id: &str,
    state: &StateFiles,
    resuming: bool,
    cur: &super::Layout,
) -> Result<()> {
    let steer = "A disk in this pool is degraded, missing, failing, or pending recovery; use Replace instead of auto-growing folders";
    require(!cur.needs_repair(), steer)?;
    require(
        s.pending_job(id)?.is_none()
            && !s.has_active_job(id)?
            && super::parity::reshape::pending_job(&s.journal, id)?.is_none()
            && super::cache_replace::pending(s, id)?.is_none(),
        steer,
    )?;
    for job_name in [
        "parity-expand-job",
        "parity-evacuate-job",
        "fast-mirror-create-job",
        "fast-mirror-replace-job",
    ] {
        if resuming && job_name == "parity-expand-job" {
            continue;
        }
        let jp = format!("pools/{id}/{job_name}");
        if s.journal.exists(&jp)? {
            let val: Option<serde_json::Value> = s.journal.single(&jp)?;
            require(val.is_none(), steer)?;
        }
    }
    // Verify every runtime parity tier AND FastMirror md device is healthy (not degraded/missing).
    let check_md_healthy = |md_path: &str| -> Result<()> {
        let real = std::fs::canonicalize(md_path).map_err(|_| invalid(steer))?;
        let kname = real
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid(steer))?;
        let deg = std::fs::read_to_string(format!("/sys/block/{kname}/md/degraded"))
            .map_err(|_| invalid(steer))?;
        require(deg.trim() == "0", steer)?;
        Ok(())
    };
    let there = |home: &str| !cur.home_given_up(home);
    for ps in cur.parity_sets.iter().filter(|p| there(&p.fs_uuid)) {
        for md_path in super::parity::all_tier_md_paths(id, ps) {
            check_md_healthy(&md_path)?;
        }
    }
    for fm in cur.fast_mirrors.iter().filter(|f| there(&f.fs_uuid)) {
        let md_path = super::ssd_tier::fast_mirror_md_path(id, &fm.home_id);
        check_md_healthy(&md_path)?;
    }
    // Check live disk inventory for missing or SMART-failing pool members (fail closed on gather error).
    let live_disks = crate::storage::inventory::gather_with(&state.durable_checked()?, Some(s))?;
    for m in &cur.members {
        let found = live_disks.iter().find(|d| d.disk.id == m.disk.id);
        require(
            found.is_some_and(|d| d.disk.health != enzimos_server_protocol::DiskHealth::Failing),
            steer,
        )?;
    }
    Ok(())
}

/// What unused space on the disks of this pool can be added to its Protected folders.
fn plan_growth(
    s: &Store,
    id: &str,
    layout: &super::Layout,
    keep_as_spare: bool,
    new_disk: Option<super::preview::MediaKind>,
) -> Result<super::preview::AutoGrowPlan> {
    let mut free = BTreeMap::new();
    if let Some(media) = new_disk {
        free.insert("new".to_owned(), (media, u64::MAX));
    }
    for m in &layout.members {
        // Never silently skip unreadable/missing disks: treat any report failure as blocking!
        let (_, extents) = super::provision::report(id, m).map_err(|_| {
            invalid(
                "A disk in this pool is unreadable or missing; use Replace instead of auto-growing folders",
            )
        })?;
        let space = super::placement::Space {
            free_extents: extents,
            ..super::provision::blank_space(m)
        };
        free.insert(
            m.records_guid.clone(),
            (
                detect_member_media(m),
                super::placement::available(&space)?.saturating_mul(super::placement::EXTENT),
            ),
        );
    }
    let degraded =
        layout.needs_repair() || super::parity::reshape::pending_job(&s.journal, id)?.is_some();
    Ok(super::preview::plan_autogrow_for_new_disk(
        layout,
        &free,
        &s.host_budget()?,
        degraded,
        keep_as_spare,
    ))
}

/// The disks and the size for growing when the person didn't choose any.
fn automatic_growth(s: &Store, id: &str, layout: &super::Layout) -> Result<Value> {
    let plan = plan_growth(s, id, layout, false, None)?;
    if matches!(plan, super::preview::AutoGrowPlan::Full { .. }) {
        return Err(super::ledger::no_place(
            "This server can't give Protected folders more space.",
            2,
            &s.host_budget()?,
        ));
    }
    let super::preview::AutoGrowPlan::ExpandParity {
        home_id,
        members,
        member_bytes,
        usable_gain_bytes,
        ..
    } = plan
    else {
        return Err(crate::operation::Refusal(
            "smart-expand-no-room",
            "This needs unused space on at least two disks. Add another disk first.".into(),
        ));
    };
    Ok(json!({
        "homeId": home_id,
        "members": members,
        "memberBytes": member_bytes,
        "usableGainBytes": usable_gain_bytes,
    }))
}

fn parse_journal_mib(params: &Value) -> Result<u32> {
    let j_u64 = match params.get("journalMiB") {
        None | Some(Value::Null) => super::parity::DEFAULT_JOURNAL_BYTES >> 20,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| invalid("invalid integrity journal size (must be 4 or 8 MiB)"))?,
    };
    require(
        j_u64 == 4 || j_u64 == 8,
        "unsupported integrity journal size (only 4 MiB and 8 MiB are qualified)",
    )?;
    Ok(j_u64 as u32)
}

#[derive(Clone)]
pub(super) struct Operation {
    restoring: bool,
    stage_id: Option<String>,
    kind: &'static str,
    mount: IntentMount,
    state: StateFiles,
}

fn replacement_stopping() -> bool {
    crate::power::POWER_TIMER.pending() || super::writers::cohort::stopping()
}

fn replacement_ready(pool: &str) -> Result<()> {
    let checking = super::pool_owners().lock().is_ok_and(|owners| {
        owners.get(pool).is_some_and(|(owner, _)| {
            matches!(
                owner.as_str(),
                "smart-pool-scrub" | "smart-parity-set-scrub"
            )
        })
    });
    if checking || replacement_stopping() {
        return Err(super::unavailable(super::BUSY));
    }
    Ok(())
}

// A slow read can hold up the journal, but replaying any part of
// the disk change itself could overwrite data.
fn wait_for_replacement<T>(
    budget: std::time::Duration,
    progress: Option<&ProgressFn>,
    mut open: impl FnMut(std::time::Instant) -> Result<T>,
) -> Result<T> {
    use std::time::{Duration, Instant};
    let end = Instant::now() + budget;
    let mut announced = false;
    while !replacement_stopping() && Instant::now() < end {
        match open(end) {
            Err(e) if e.0 == "storage-state-unavailable" && e.1 == super::BUSY => {
                if replacement_stopping() {
                    break;
                }
                if let Some(progress) = progress
                    && !announced
                {
                    progress("waiting-for-replacement");
                    announced = true;
                }
                // Let saves and the check advance between lock attempts.
                std::thread::sleep(
                    Duration::from_secs(2).min(end.saturating_duration_since(Instant::now())),
                );
            }
            result if Instant::now() < end && !replacement_stopping() => return result,
            _ => break,
        }
    }
    Err(super::unavailable(super::BUSY))
}

#[test]
fn replacement_waits_only_for_contention() {
    use std::time::Duration;
    let mut attempts = 0;
    let result: Result<()> = wait_for_replacement(Duration::from_secs(5), None, |_| {
        attempts += 1;
        match attempts {
            1 => Err(super::unavailable(super::BUSY)),
            2 => Err(super::unavailable("disk missing")),
            _ => panic!("retried a disk failure"),
        }
    });
    assert_eq!(result.unwrap_err().1, "disk missing");
    let late = wait_for_replacement(Duration::from_millis(5), None, |end| {
        std::thread::sleep(end.saturating_duration_since(std::time::Instant::now()));
        Ok(())
    });
    assert_eq!(late.unwrap_err().1, super::BUSY);
}

/// Does a change that follows from one the owner reviewed.
pub(super) fn run_change(
    kind: &'static str,
    mount: &IntentMount,
    state: &StateFiles,
    params: &Value,
) -> Result<()> {
    Operation::new(kind, mount, state).run_now(params).map(drop)
}

impl Operation {
    pub(super) fn new(kind: &'static str, mount: &IntentMount, state: &StateFiles) -> Self {
        Self {
            restoring: false,
            stage_id: None,
            kind,
            mount: mount.clone(),
            state: state.clone(),
        }
    }

    pub(super) fn for_restore(mut self, stage_id: Option<String>) -> Self {
        self.stage_id = stage_id;
        self.restoring = true;
        self
    }

    fn folder_id(&self) -> Result<String> {
        self.stage_id.clone().map_or_else(super::nonce, Ok)
    }

    /// The whole replacement can take a day, and folders stay in use meanwhile.
    fn beside(&self, s: &Store, id: &str, layout: &super::Layout, params: &Value) -> Result<Value> {
        use super::jobs::Step;
        use super::parity::reshape::live;
        let source = params["member"].as_str().unwrap_or_default();
        if let Some(why) = live::offer(s, id, layout, source)? {
            return Err(invalid(why.text()));
        }
        let mut rest = layout.clone();
        rest.parity_sets.retain(|set| !set.has_member(source));
        let old = layout.members.iter().find(|m| m.records_guid == source);
        let old = old.ok_or_else(|| invalid("unknown disk"))?;
        let op = enzimos_server_protocol::SmartOperation::SmartPoolDiskReplace;
        let steps = if rest.areas.iter().any(|a| a.devices.contains_key(source)) {
            super::topology::plan(&rest, params, self.kind)?.1
        } else {
            require(
                params["confirm"] == old.disk.serial && !old.disk.serial.is_empty(),
                "type the source serial",
            )?;
            vec![Step::RetireMember {
                source: source.into(),
            }]
        };
        super::topology::spare(layout, source, &params["target"])?;
        super::topology::capacity(id, layout, params, &steps, None)?;
        Ok(
            json!({"params":params,"revision":s.history(id)?.tip(),"layout":layout,"operation":op,"steps":steps,"beside":true}),
        )
    }

    /// Reviews and does the change without a person in between.
    pub(super) fn run_now(&self, params: &Value) -> Result<Value> {
        self.run_in_turn(params, None)
    }

    pub(super) fn perform_reviewed(&self, plan: &Value) -> Result<Value> {
        self.perform(plan, &(std::sync::Arc::new(|_: &str| {}) as ProgressFn))
    }

    pub(super) fn run_in_turn(
        &self,
        params: &Value,
        turn: Option<tokio::sync::MutexGuard<'static, ()>>,
    ) -> Result<Value> {
        let plan = {
            let _priority = super::writers::priority::policy(self.kind)?;
            self.review(&Store::review_policy(self.mount.clone())?, params)?
        };
        let progress: ProgressFn = std::sync::Arc::new(|_: &str| {});
        self.perform_with_turn(&plan, &progress, turn)
    }
}

impl Store {
    pub(crate) fn active_members(&self) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        for pool in self.enrolled_pools()? {
            let h = self.history(&pool)?;
            if !h.destroyed
                && let Some(head) = h.head
            {
                ids.extend(head.required.into_iter().map(|m| m.disk.id));
            }
        }
        Ok(ids)
    }

    pub(crate) fn protected_disks(&self) -> Result<BTreeSet<String>> {
        Ok(self.disks_with_pool()?.into_keys().collect())
    }

    /// Every protected disk's id, with the name of its pool.
    pub(crate) fn disks_with_pool(&self) -> Result<BTreeMap<String, String>> {
        self.collect_disks(None)
    }

    pub(in super::super) fn disk_inventory(&self) -> Result<super::super::inventory::SmartDisks> {
        let mut inventory = super::super::inventory::SmartDisks::default();
        inventory.protected = self
            .collect_disks(Some(&mut inventory))?
            .into_keys()
            .collect();
        inventory
            .released
            .retain(|id| !inventory.before.contains_key(id));
        Ok(inventory)
    }

    fn collect_disks(
        &self,
        mut inventory: Option<&mut super::super::inventory::SmartDisks>,
    ) -> Result<BTreeMap<String, String>> {
        let mut disks = BTreeMap::new();
        for pool in self.enrolled_pools()? {
            let h = self.history(&pool)?;
            let (job, given_up) = self.disk_jobs(&pool)?;
            if let Some(info) = inventory.as_deref_mut() {
                self.collect_left_before(&h, &mut info.before)?;
                info.released
                    .extend(given_up.into_iter().map(|m| m.records_guid));
            }
            let settled = (!h.destroyed || inventory.is_some())
                && h.settled()
                && job.is_none()
                && super::disk_move::open_job(self, &pool)?.is_none()
                && super::cache_replace::pending(self, &pool)?.is_none();
            if h.destroyed && job.is_none() {
                if let (Some(info), Some(head)) = (inventory.as_deref_mut(), h.head) {
                    info.released.extend(
                        head.required
                            .into_iter()
                            .chain(head.retired)
                            .map(|m| m.records_guid),
                    );
                }
                continue;
            }
            let mut ids = BTreeSet::new();
            let has_head = h.head.is_some();
            if let Some(head) = h.head.or(h.origin) {
                let erasable = if settled {
                    self.erasable(&pool, head.released)
                } else {
                    vec![]
                };
                if has_head && let Some(info) = inventory.as_deref_mut() {
                    info.released.extend(erasable.iter().cloned());
                }
                let released = |m: &super::Member| erasable.contains(&m.records_guid);
                ids.extend(
                    head.required
                        .iter()
                        .chain(head.retired.iter().filter(|m| !released(m)))
                        .map(|m| m.disk.id.clone()),
                );
            } else {
                let initial: Value = self.journal.single(&format!("pools/{pool}/provision"))?;
                let members: Vec<super::Member> =
                    serde_json::from_value(initial["members"].clone()).map_err(invalid)?;
                ids.extend(members.into_iter().map(|m| m.disk.id));
            }
            if let Some(j) = job {
                for step in j.steps {
                    if let super::jobs::Step::NewDisk { member } = step {
                        ids.insert(member.disk.id);
                    }
                }
            }
            let name = self.pool_name(&pool).unwrap_or_default();
            disks.extend(ids.into_iter().map(|id| (id, name.clone())));
        }
        Ok(disks)
    }
}

impl Operation {
    pub(super) fn review(&self, s: &Store, params: &Value) -> Result<Value> {
        require(
            self.kind != "smart-parity-set-reshape",
            "This disk change is unavailable. Use the Storage page to add space or replace a disk.",
        )?;
        if self.kind == "smart-pool-import" {
            return super::adoption::review(s, &self.state, params);
        }
        let id = pool(params)?;
        if !self.everyday() {
            super::scrub_pace::waiting(Some(id));
        }
        s.history(id)?.check_excluded()?;
        if self.kind == "smart-folder-share" {
            super::returned::allow_share(id, &params["folder"])?;
        }
        require(
            !super::go_back::checking(id),
            super::go_back::STILL_CHECKING,
        )?;
        require(!super::replacing(id), super::POOL_BUSY)?;
        require(
            self.kind == "smart-pool-adjudicate" || !super::crypto::changing(&s.journal, id)?,
            "finish key rotation before changing this pool",
        )?;
        if params["folder"].is_string() {
            rewrite::guard(s, id, params, self.kind == "smart-folder-share")?;
        }
        if self.kind == super::again::KIND {
            return super::again::review(s, &self.state, id, params);
        }
        let mut automatic_member_bytes = None;
        let mut chosen_growth = None;
        let h = s.history(id)?;
        let replacement = super::cache_replace::pending(s, id)?;
        if let Some(job) = &replacement
            && self.kind != "smart-pool-adjudicate"
        {
            require(
                self.kind == "smart-pool-job-control"
                    && matches!(
                        params["action"].as_str(),
                        Some("resume-cache-replace" | "abort-cache-replace")
                    )
                    && !super::pool_busy(id),
                "resume the pending cache replacement first",
            )?;
            if params["action"] == "abort-cache-replace" {
                let l = s.verified_layout(id)?;
                require(
                    h.tip().is_some_and(|r| job.original(r, &l)),
                    "cache already replaced",
                )?;
            }
            return Ok(json!({"params":params,"revision":h.tip(),"cacheReplacement":job}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "cancel-fast-mirror" {
            let job = super::ssd_tier::FastMirrorCreateJob::pending(s, id)?
                .ok_or_else(|| invalid(super::PLAN_CHANGED))?;
            require(
                !super::pool_busy(id)
                    && params["homeId"] == job.home_id
                    && job.cancellable(s.verified_layout(id)?.as_ref()),
                super::PLAN_CHANGED,
            )?;
            return Ok(json!({"params":params,"revision":h.tip(),"creation":job}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "cancel-folder-copy" {
            return super::returned::cancel(id, params, false);
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "stop-growing" {
            require(
                super::expand::running(id) || super::expand::can_stop(s, id),
                "This can't be stopped any more. It has finished or is about to.",
            )?;
            return Ok(json!({"params":params}));
        }
        if self.kind == "smart-pool-job-control"
            && matches!(
                params["action"].as_str(),
                Some("resume-reshape" | "cancel-reshape")
            )
        {
            let job = super::parity::reshape::pending_job(&s.journal, id)?;
            if super::parity::reshape::live::controls(&s.journal, id, job.as_ref())? {
                return Ok(json!({"params":params}));
            }
            let job = job.ok_or_else(|| invalid("no pending parity change"))?;
            require(!super::pool_busy(id), "parity operation still running")?;
            if params["action"] == "cancel-reshape" {
                job.check_cancel(s.verified_layout(id)?.as_ref())?;
            }
            return Ok(json!({"params":params,"revision":h.tip(),"reshape":job}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "continue-repair" {
            let job = super::parity::rebuild::current(&s.journal, id, &*s.verified_layout(id)?)?
                .ok_or_else(|| invalid("no pending disk repair"))?;
            require(!super::pool_busy(id), "disk repair still running")?;
            return Ok(json!({"params":params,"revision":h.tip(),"rebuild":job}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "forget-unchecked" {
            return Ok(json!({"params":params,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "leave-disk" {
            super::failing::may_leave(s, &self.state, id, params)?;
            return Ok(json!({"params":params,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "forget-findings" {
            require(
                super::parity::rebuild::pending(&s.journal, id)?.is_none(),
                "Finish the repair first.",
            )?;
            return Ok(json!({"params":params,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "open-older-copy" {
            require(
                params["acceptOlder"] == true,
                "Confirm that newer files on the missing disk stay out of this folder.",
            )?;
            s.check_pool_admitted(id)?;
            require(!super::pool_busy(id), "pool is busy with another operation")?;
            fast_mirror(s.verified_layout(id)?.as_ref(), params)?;
            return Ok(json!({"params":params,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control"
            && matches!(
                params["action"].as_str(),
                Some("copy-newer-files" | "release-newer-files" | "copy-retired-folder")
            )
        {
            s.check_pool_admitted(id)?;
            require(!super::pool_busy(id), "pool is busy with another operation")?;
            let layout = s.verified_layout(id)?;
            if params["action"] == "copy-retired-folder" {
                super::returned::review_folder(s, id, &layout, params)?;
            } else {
                super::returned::review(&s.journal, id, &layout, params)?;
            }
            return Ok(json!({"params":params,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "finish-import" {
            require(
                h.origin.is_some() && h.settled() && !h.destroyed && s.pending_job(id)?.is_none(),
                "no adopted decision",
            )?;
            let layout = s.verified_layout(id)?;
            require(
                super::adoption::unfinished(s, id, &layout)? && params["confirm"] == layout.name,
                "no matching unfinished adoption",
            )?;
            return Ok(json!({"params":params,"layout":layout,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "abandon-provision" {
            require(
                !h.destroyed
                    && h.origin.is_none()
                    && h.tip().is_none()
                    && h.settled()
                    && s.pending_job(id)?.is_none()
                    && !s.journal.exists(&format!("pools/{id}/geometry"))?,
                "only incomplete disk preparation can be abandoned",
            )?;
            let initial: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            require(
                params["confirm"].is_string() && params["confirm"] == initial["request"]["name"],
                "type the pool name",
            )?;
            return Ok(
                json!({"params":params,"initial":initial,"installation":s.installation(),"partialMediaRequiresSeparateErase":true}),
            );
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "discard-provision" {
            let layout = s.discard_candidates(id)?;
            require(
                params["confirm"] == layout.name && params["discard"] == "Erase incomplete pool",
                "confirm permanent erasure of the incomplete pool",
            )?;
            return Ok(
                json!({"params":params,"eraseOnly":layout.members,"installation":s.installation()}),
            );
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "finish-provision" {
            require(
                !s.partial_format(id)?,
                "interrupted format requires discard",
            )?;
            require(
                !h.destroyed && h.tip().is_none() && h.settled() && s.pending_job(id)?.is_none(),
                "not provisionable",
            )?;
            let geometry: super::Layout = s.journal.single(&format!("pools/{id}/geometry"))?;
            geometry.validate_geometry(s.installation())?;
            require(params["confirm"] == geometry.name, "type the pool name")?;
            let initial: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            return Ok(
                json!({"params":params,"geometry":geometry,"initial":initial,"installation":s.installation()}),
            );
        }
        if self.kind == "smart-pool-job-control" {
            let j = s.pending_job(id)?.ok_or_else(|| invalid("no active job"))?;
            let action = s.stopped_action(&j)?;
            if j.operation == enzimos_server_protocol::SmartOperation::SmartPoolDestroy {
                require(
                    action == "cancel" || params["confirm"] == j.layout.name,
                    "confirm the pool name to resume destruction",
                )?;
            }
            require(
                params["job"] == j.id
                    && matches!(action, "resume" | "cancel")
                    && params["action"] == action,
                "job recovery action changed",
            )?;
            return Ok(
                json!({"params":params,"job":j,"revision":h.tip(),"installation":s.installation()}),
            );
        }
        let interrupted = s.pending_job(id)?;
        require(!h.destroyed, "pool destroyed")?;
        if let Some(job) = &interrupted {
            require(
                self.kind == "smart-pool-adjudicate" && s.stopped_action(job)? == "adjudicate",
                "resume the active job",
            )?;
        }
        let head = h
            .head
            .as_ref()
            .ok_or_else(|| invalid("no local decision"))?;
        super::activation::check_inventory(&head.required)?;
        let owner = self.kind == "smart-pool-adjudicate";
        let mut selected = head
            .required
            .iter()
            .map(|m| m.records_guid.clone())
            .collect::<BTreeSet<_>>();
        let mut resume_creation = false;
        if owner {
            let ids: Vec<String> =
                serde_json::from_value(params["keep"].clone()).map_err(invalid)?;
            let chosen = ids.iter().cloned().collect::<BTreeSet<_>>();
            require(
                !ids.is_empty() && ids.len() == chosen.len() && chosen.is_subset(&selected),
                "unknown or duplicate survivor",
            )?;
            let decision = decision_inventory(s, id)?;
            resume_creation = decision["resumeCreation"] == true;
            require(
                decision["review"]["keep"] == params["keep"] && decision["offlineReady"] == true,
                "verified survivors or offline prerequisites changed",
            )?;
            require(
                decision["waiting"]["comparing"] != true,
                "The server is still checking the disk that came back. Try again in a minute.",
            )?;
            require(
                params["acceptDamage"] == true || decision["waiting"]["for"] != "cutOff",
                "Power was lost while files were being saved. Confirm that files may be damaged.",
            )?;
            for (guid, folders) in s.needed(id)? {
                require(
                    chosen.contains(&guid),
                    &format!(
                        "A connected disk has the only copy of {}. It can't be left out. Check its cable and power. If it is broken, disconnect it first and then continue without it. Those files are then lost.",
                        folders.join(", ")
                    ),
                )?;
            }
            selected = chosen;
        } else {
            s.check_loss(id)?;
            require(h.settled(), "unfinished record transaction")?;
        }
        let mut disks = Vec::new();
        for m in &head.required {
            if selected.contains(&m.records_guid) {
                let disk = RecordDisk::preview(m.clone())?;
                if !owner {
                    require(
                        super::assembly::inspect(&h, &disk)?.state == MemberState::Current,
                        "unverified member",
                    )?;
                }
                disks.push(disk);
            }
        }
        for m in head.kept() {
            if !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", m.records_guid)) {
                let disk = RecordDisk::preview(m.clone())?;
                require(
                    super::assembly::inspect(&h, &disk)?.state == MemberState::Stale,
                    "conflicting retired disk",
                )?;
            }
        }
        let (revision, mut layout) = s.resolution(id, &disks)?;
        drop(disks);
        layout.complete(s.local(id, Default::default())?);
        if owner {
            let live = s.survivable(id, &h)?;
            for a in layout.areas.iter().filter(|_| !live) {
                require(
                    !super::linux::in_use(&a.fs_uuid)?,
                    "take pool offline before adjudication",
                )?;
            }
            for m in head
                .required
                .iter()
                .filter(|m| !live && !selected.contains(&m.records_guid))
            {
                for area in &layout.areas {
                    require(
                        !Path::new(&super::activation::lv_path(id, m, &area.fs_uuid))
                            .try_exists()
                            .map_err(super::unavailable)?,
                        "deactivate excluded legs before adjudication",
                    )?;
                }
            }
        }
        require(
            !super::adoption::unfinished(s, id, &layout)?,
            "finish adoption first",
        )?;
        // Per-pool ownership fence and pending-job check before any mutation.
        let repair = super::parity::rebuild::current(&s.journal, id, &layout)?;
        let removing_stopped = self.kind == "smart-folder-delete"
            && repair.as_ref().is_some_and(|job| {
                layout
                    .folders
                    .iter()
                    .any(|f| params["folder"] == f.id && job.read_view(&layout, &f.area).is_some())
            });
        if let Some(job) = repair {
            require(
                self.kind == "smart-pool-adjudicate"
                    || self.kind == "smart-pool-destroy" && !job.unattended()
                    || self.everyday() && job.checking()
                    || self.kind == "smart-pool-disk-replace" && job.another_disk(params)
                    || removing_stopped,
                "a lost disk is being replaced. Finish that repair first",
            )?;
        }
        require(self.everyday() || !super::expand::creating(id), CREATING)?;
        require(
            self.everyday() || !super::expand::running(id),
            "The Protected folders of this pool are getting more space. Wait until that has finished, or choose Stop growing on the page of this pool first.",
        )?;
        if let Some(plan) = super::parity::reshape::live::planned(&s.journal, id)?
            && !plan.waiting(&layout)
        {
            require(
                self.everyday() || self.kind == "smart-pool-adjudicate" || plan.asked_for(params),
                super::parity::reshape::live::BUSY,
            )?;
        }
        require(
            self.everyday() || !super::pool_checking(id),
            "A check is running on this pool. Try again when it has finished.",
        )?;
        require(!super::disk_move::running(id), super::disk_move::BUSY)?;
        require(
            !super::refilling(id),
            "a lost disk is being replaced. Finish that repair first",
        )?;
        require(!super::pool_held(id), super::POOL_BUSY)?;
        if self.kind == "smart-folder-snapshot"
            && let Some(f) = layout.folders.iter().find(|f| params["folder"] == f.id)
        {
            require(!awaits_check(s, id, &layout, &f.area), AWAITS_CHECK)?;
        }
        require(
            self.kind == "smart-pool-adjudicate"
                || super::parity::reshape::pending_job(&s.journal, id)?.is_none_or(|job| {
                    self.everyday() && super::parity::reshape::live::active(&job)
                        || self.kind == "smart-pool-destroy" && !job.unattended()
                }),
            "resume the offline parity change before further mutations",
        )?;
        if !self.everyday()
            && let Some(job) = super::create::pending(s, id)?
        {
            // Activation clears the job only after the decided set can open.
            require(resume_creation && decided_creation(&job, &layout), CREATING)?;
        }
        if matches!(
            self.kind,
            "smart-parity-set-reshape"
                | "smart-parity-expand"
                | "smart-parity-evacuate"
                | "smart-cache-attach"
        ) {
            super::ready::require_done(&layout)?;
        }
        let djob_path = format!("pools/{id}/device-change-job");
        if s.journal.exists(&djob_path)? {
            let active_djob: Option<super::live_change::DeviceChangeJob> =
                s.journal.single(&djob_path)?;
            // The owner can give up a disk that a stopped move waits for, or
            // the whole pool.
            let stopped = |job: &super::live_change::DeviceChangeJob| job.problem.is_some();
            require(
                owner
                    || active_djob
                        .as_ref()
                        .is_none_or(|job| self.kind == "smart-pool-destroy" && stopped(job)),
                super::disk_move::BUSY,
            )?;
        }
        if !(self.restoring && self.kind == "smart-folder-delete") {
            super::bring::guard(id, self.kind, &layout, params)?;
        }
        if matches!(self.kind, "smart-folder-delete" | "smart-pool-destroy") {
            self.require_unused(&layout, params, None)?;
        }
        if !owner && !removing_stopped {
            let degraded = super::activation::degraded(&layout);
            // A repair goes on beside homes that a lost disk has fenced.
            // Deleting the pool stops its apps and VMs itself.
            let deletes = self.kind == "smart-pool-destroy";
            let idle = !degraded
                && if deletes {
                    without_editors(id, &layout)
                } else {
                    homes_idle(id, &layout)
                };
            require(
                layout.writers_active.is_none() || degraded || self.beside_writers() || idle,
                if deletes {
                    EDITORS_ACTIVE_REFUSAL
                } else {
                    writers_refusal(id)
                },
            )?;
            if self.kind == "smart-pool-destroy" {
                s.check_erasable(&revision, &layout)?;
            } else if degraded {
                // A repair that can't be planned must not block the other changes.
                let choice = repair_choice(s, &self.state, id, &layout).unwrap_or_default();
                let healthy = |area: &str| !layout.home_closed(area);
                let mirror = params["autoGrow"] != true
                    && layout
                        .fast_mirrors
                        .iter()
                        .any(|f| layout.home_degraded(&f.fs_uuid));
                let returned = self.kind == "smart-pool-disk-add"
                    && returned_disk(s, &self.state, id, &layout)
                        .unwrap_or_default()
                        .is_some_and(|disk| params["disk"] == disk);
                let closed = choice["closed"] == true;
                require(params["growFolder"].is_null(), EXTENDS_LATER)?;
                if self.kind == "smart-pool-disk-add" && (mirror || returned || closed) {
                    require(
                        !super::pool_busy(id)
                            && !s.has_other_job(id)?
                            && !s.fast_mirror_fills(id)?,
                        if mirror {
                            "A Fast mirror is still being rebuilt. Add the disk when that is done."
                        } else {
                            super::BUSY
                        },
                    )?;
                }
                let allowed = match self.kind {
                    "smart-folder-share" | "smart-pool-schedule-set" => true,
                    "smart-folder-snapshot" => layout
                        .folders
                        .iter()
                        .any(|f| params["folder"] == f.id && healthy(&f.area)),
                    "smart-folder-create" => params["area"].as_str().is_some_and(healthy),
                    _ if self.beside_lost() && !layout.needs_repair() => {
                        require(!aims_at_lost(&layout, params), LOST_FOLDER)?;
                        super::activation::writable(id, &layout)?;
                        let mut inventory = inventory(s, id, &layout, &revision)?;
                        let areas: Vec<enzimos_server_protocol::SmartArea> =
                            serde_json::from_value(inventory["areas"].take()).map_err(invalid)?;
                        let mut areas = areas.iter().filter(|a| !layout.home_given_up(&a.id));
                        require(areas.all(|a| a.writable), "pool not verified writable")?;
                        true
                    }
                    "smart-fast-discard" => {
                        params["discard"] == super::discard::REMOVE_FOLDER
                            || choice["action"] == "discard-fast"
                                && params["area"] == choice["area"]
                    }
                    "smart-pool-disk-add" => {
                        // A Fast mirror is repaired with a disk that is in the pool.
                        mirror
                            || choice["action"] == "add"
                                && choice["candidates"]
                                    .as_array()
                                    .is_some_and(|ids| ids.contains(&params["disk"]))
                            || returned && choice["action"] != "repairing"
                            || closed
                    }
                    "smart-pool-disk-replace" => {
                        (choice["action"] == "replace" || choice["action"] == "rejoin")
                            && params["member"] == choice["member"]
                            && choice["targets"]
                                .as_array()
                                .is_some_and(|targets| targets.contains(&params["target"]))
                    }
                    "smart-fast-mirror-replace"
                    | "smart-fast-mirror-one-side"
                    | "smart-cache-detach"
                    | "smart-cache-discard"
                    | "smart-parity-set-scrub"
                    | "smart-parity-set-maintenance" => true,
                    "smart-pool-scrub" => {
                        !layout.needs_repair()
                            || !layout.local.damaged.is_empty()
                            || layout.homes().any(|area| {
                                !layout.home_degraded(area) && awaits_check(s, id, &layout, area)
                            })
                    }
                    _ => false,
                };
                require(allowed || layout.needs_repair(), &only_lost(&layout))?;
                require(
                    allowed,
                    if layout.lacks_disk() {
                        "A disk of this pool has to be replaced first. Open the pool on the Storage page"
                    } else {
                        "A folder of this pool can't be saved to for now. Open the pool on the Storage page"
                    },
                )?;
            } else if layout.areas.is_empty() && layout.folders.is_empty() {
                return Err(invalid("release the empty pool first"));
            } else if !matches!(self.kind, "smart-cache-detach" | "smart-cache-discard") {
                super::activation::writable(id, &layout)?;
                require(
                    inventory(s, id, &layout, &revision)?["health"] == "ok",
                    "pool not verified writable",
                )?;
            }
            if idle && !self.beside_writers() {
                // They are closed before the change starts.
                layout.writers_active = None;
                layout.active_writer_homes.clear();
            }
        }
        if self.kind == "smart-pool-reassign-owners" {
            let steps = super::audit::owners(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":enzimos_server_protocol::SmartOperation::SmartPoolReassignOwners,"steps":steps}),
            );
        }
        if self.kind == "smart-fast-discard" && params["discard"] == super::discard::REMOVE_FOLDER {
            let area = params["area"].as_str().unwrap_or_default();
            let volumes = super::discard::plan_removal(s, id, &layout, area)?;
            let mut lost = layout.clone();
            lost.folders.retain(|f| f.area == area);
            self.require_unused(
                &lost,
                &Value::Null,
                Some(&super::workloads::alias(id, area)),
            )?;
            let affected = super::workloads::review_removal(&self.state, id, area)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":enzimos_server_protocol::SmartOperation::SmartFastDiscard,"volumes":volumes,"lostStorage":affected}),
            );
        }
        if self.kind == "smart-fast-discard" {
            let steps = super::discard::plan(s, id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":enzimos_server_protocol::SmartOperation::SmartFastDiscard,"steps":steps}),
            );
        }
        if self.kind.starts_with("smart-pool-disk-") && self.kind != "smart-pool-disk-add" {
            let mut half = None;
            let continues = super::parity::reshape::live::planned(&s.journal, id)?
                .is_some_and(|plan| plan.asked_for(params));
            let live = |m: &super::Member| params["member"] == m.records_guid;
            if self.kind == "smart-pool-disk-replace"
                && layout.members.iter().any(live)
                && (layout.parity_sets.iter())
                    .any(|set| params["member"].as_str().is_some_and(|m| set.has_member(m)))
            {
                return self.beside(s, id, &layout, params);
            }
            if self.kind == "smart-pool-disk-replace"
                && let Some(request) = half_request(id, &layout, params)
            {
                Self::new("smart-fast-mirror-replace", &self.mount, &self.state)
                    .review(s, &request)?;
                half = Some(lost_half(s, id, &layout, &params["member"])?);
            }
            let mut rest = without_half(&layout, &params["member"]);
            if let Some(target) = params["target"].as_str().filter(|_| continues) {
                // These parts moved to the new disk already.
                rest.parity_sets.retain(|set| !set.has_member(target));
            }
            let source = params["member"].as_str().unwrap_or_default();
            let empty = continues
                && layout.members.iter().any(live)
                && !rest.areas.iter().any(|a| a.devices.contains_key(source));
            let (op, steps) = if empty {
                let source = source.into();
                (
                    enzimos_server_protocol::SmartOperation::SmartPoolDiskReplace,
                    vec![super::jobs::Step::RetireMember { source }],
                )
            } else {
                super::topology::plan(&rest, params, self.kind)?
            };
            let total = super::topology::capacity(id, &layout, params, &steps, half)?;
            if op == enzimos_server_protocol::SmartOperation::SmartPoolDiskReplace {
                super::parity::rebuild::admit(
                    &s.journal,
                    id,
                    &layout,
                    params["member"].as_str().unwrap_or_default(),
                    params["target"].as_str().unwrap_or_default(),
                    params["acceptDamage"] == true,
                )?;
            }
            let mut plan = json!({"params":params,"revision":revision,"layout":layout,"operation":op,"steps":steps});
            if let Some(half) = half {
                plan["newDisk"] = json!({"total":total,"mirror":half});
            }
            return Ok(plan);
        }
        if self.kind == "smart-pool-schedule-set" {
            require(
                params["days"].as_u64().is_some_and(|n| n <= 365),
                "invalid scrub schedule",
            )?;
            return Ok(json!({"params":params,"revision":revision,"previous":s.schedule(id)?}));
        }
        if self.kind == "smart-folder-snapshot-policy-set" {
            super::schedule::parse(params)?;
            require(
                params["remove"].is_null() || params["remove"].is_boolean(),
                "invalid snapshot removal",
            )?;
            require(
                layout
                    .folders
                    .iter()
                    .any(|f| params["folder"] == f.id && f.retained_until.is_none()),
                "missing folder",
            )?;
            return Ok(json!({"params":params}));
        }
        if self.kind == "smart-folder-snapshot-delete" {
            let (_, snapshot) = super::schedule::chosen(&layout, params)?;
            super::schedule::unused(&snapshot.id)?;
            return Ok(json!({"params":params,"removesSnapshot":snapshot}));
        }
        if matches!(self.kind, "smart-pool-area-create" | "smart-pool-disk-add") {
            if !params["growFolder"].is_null() {
                let grows = self.kind == "smart-pool-disk-add"
                    && params["autoGrow"] != true
                    && params["keepAsSpare"] != true;
                require(grows, "only a disk that is added can extend a folder")?;
                folder_growth(&layout, params, None)?;
            }
            let reservation =
                super::provision::reserve(s, &self.state, id, &layout, params, self.kind)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"vmPoolWarning":reservation["vmPoolWarning"],"reservation":reservation}),
            );
        }
        if self.kind == "smart-pool-grow" {
            require(
                super::ssd_tier::FastMirrorCreateJob::pending(s, id)?.is_none(),
                super::POOL_BUSY,
            )?;
            let steps = super::growth::plan(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"steps":steps}),
            );
        }
        if self.kind == "smart-folder-preset-set" {
            let transfer = super::conversion::plan(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"transfer":transfer}),
            );
        }
        if self.kind == "smart-folder-share" {
            super::readiness::validate(&layout, params)?;
        } else if self.kind == "smart-parity-set-create" {
            let raw_members: Vec<String> =
                serde_json::from_value(params["members"].clone()).map_err(invalid)?;
            let members = super::policy::validate_raw_members(&raw_members)?;
            let member_bytes = params["memberBytes"]
                .as_u64()
                .ok_or_else(|| invalid("missing memberBytes"))?;
            let j_u64 = params["journalMiB"]
                .as_u64()
                .unwrap_or(super::parity::DEFAULT_JOURNAL_BYTES >> 20);
            require(
                j_u64 == 4 || j_u64 == 8,
                "unsupported integrity journal size (only 4 MiB and 8 MiB are qualified)",
            )?;
            let journal_mib = j_u64 as u32;
            require(
                ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES).contains(&member_bytes)
                    && member_bytes.is_multiple_of(super::placement::EXTENT),
                "invalid parity member size",
            )?;
            let policy = super::policy::LayoutPolicy {
                recipe: super::policy::Recipe::Parity { p: 1 },
                scope: super::policy::DiskScope::Exact {
                    members: members.clone(),
                },
                media: super::policy::MediaFilter::Any,
                cache: None,
            };
            let active: BTreeSet<String> = layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            let retired: BTreeSet<String> = layout
                .retired
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            if let Err(refusals) = super::policy::validate_policy(
                &policy,
                &active,
                &retired,
                super::policy::ValidationMode::CreateOrModify,
            ) {
                return Err(invalid(
                    refusals
                        .into_iter()
                        .map(|r| r.message)
                        .collect::<Vec<_>>()
                        .join("; "),
                ));
            }
            let budget = s.host_budget()?;
            budget.require_room(members.len(), super::ledger::NO_PARITY)?;
            // Project the resulting layout including the new parity set and enforce
            // both physical-unit recovery reserve and serialized byte cap BEFORE allocating.
            let mut projected = layout.clone();
            let stub_members = members
                .iter()
                .map(|g| super::records::ParityMember {
                    absent: Default::default(),
                    member_guid: g.clone(),
                    lv_uuid: "000000-0000-0000-0000-0000-0000-000000".into(),
                    dm_uuid: "CRYPT-INTEGRITY-00000000000000000000000000000000".into(),
                    provided_data_sectors: member_bytes / 512,
                    sector_size: 4096,
                    tag_size: 4,
                    journal_size: u64::from(journal_mib) << 20,
                    verified: true,
                })
                .collect();
            projected.parity_sets.push(super::records::ParitySet {
                home_id: "00000000000000000000000000000000".into(),
                policy,
                md_uuid: "00000000:00000000:00000000:00000000".into(),
                fs_uuid: "00000000-0000-0000-0000-000000000000".into(),
                data_offset_sectors: 262_144,
                chunk_bytes: super::parity::RAID5_CHUNK_BYTES,
                member_bytes,
                members: stub_members,
                state: super::records::ParitySetState::Ready,
                extra_tiers: vec![],
                ready: None,
                marks: super::checksums::chosen(),
            });
            super::policy::check_record_budget(&projected, true)?;
        } else if self.kind == "smart-unsafe-folder-create" {
            s.check_pool_admitted(id)?;
            require(
                !super::pool_busy(id) && !s.has_active_job(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let fname = params["name"]
                .as_str()
                .filter(|v| crate::storage::valid_name(v))
                .ok_or_else(|| invalid("invalid folder name"))?;
            require(layout.folders.len() < 1024, "folder limit reached")?;
            require(
                !layout
                    .folders
                    .iter()
                    .any(|f| f.name == fname && f.retained_until.is_none()),
                "folder name is taken",
            )?;
            require(
                params["ackSingleDiskLoss"].as_bool() == Some(true),
                "explicit single-disk loss acknowledgement is required for an Unsafe folder",
            )?;
            let member_guid = params["member"]
                .as_str()
                .ok_or_else(|| invalid("missing member disk"))?;
            let member = layout
                .members
                .iter()
                .find(|m| m.records_guid == member_guid)
                .ok_or_else(|| invalid("selected disk is not an active member of this pool"))?;
            let bytes = params["bytes"]
                .as_u64()
                .ok_or_else(|| invalid("missing initial size bytes"))?;
            require(
                ((256 << 20)..=(16u64 << 40)).contains(&bytes)
                    && bytes.is_multiple_of(super::placement::EXTENT),
                "invalid initial size for Unsafe folder",
            )?;
            let extents = bytes / super::placement::EXTENT;
            let (_, free) = super::provision::report(id, member)?;
            let space = super::placement::Space {
                free_extents: free,
                ..super::provision::blank_space(member)
            };
            require(
                extents <= super::placement::available(&space)?,
                "not enough free space on the selected disk (after recovery reserve)",
            )?;
            let policy = super::policy::LayoutPolicy {
                recipe: super::policy::Recipe::Single,
                scope: super::policy::DiskScope::Exact {
                    members: BTreeSet::from([member_guid.to_owned()]),
                },
                media: super::policy::MediaFilter::Any,
                cache: None,
            };
            let active: BTreeSet<String> = layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            let retired: BTreeSet<String> = layout
                .retired
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            if let Err(refusals) = super::policy::validate_policy(
                &policy,
                &active,
                &retired,
                super::policy::ValidationMode::CreateOrModify,
            ) {
                return Err(invalid(
                    refusals
                        .into_iter()
                        .map(|r| r.message)
                        .collect::<Vec<_>>()
                        .join("; "),
                ));
            }
            // Enforce host dedicated-home count & RAM envelope before spending extents.
            let mut probe_ledger = s.admission_ledger()?;
            probe_ledger.admit_dedicated_home_with_live_rescue(
                super::ledger::DedicatedHomeEntry {
                    pool: id.to_owned(),
                    home_id: "00000000-0000-0000-0000-000000000000".into(),
                    folder_id: "00000000000000000000000000000000".into(),
                },
            )?;
            let mut projected = layout.clone();
            projected.areas.push(super::records::Area {
                preset: enzimos_server_protocol::SmartPreset::Fast,
                fs_uuid: "00000000-0000-0000-0000-000000000000".into(),
                legs: vec![member_guid.to_owned()],
                devices: Default::default(),
                policy: Some(policy),
                striped: None,
                exclusive_folder: Some("00000000000000000000000000000000".into()),
            });
            projected.folders.push(super::records::Folder {
                id: "00000000000000000000000000000000".into(),
                name: fname.to_owned(),
                area: "00000000-0000-0000-0000-000000000000".into(),
                subvolume_id: 256,
                subvolume_uuid: "00000000-0000-0000-0000-000000000001".into(),
                retained_until: None,
                retained_from: None,
                previous_versions: None,
                snapshots: Vec::new(),
                grants: Vec::new(),
            });
            super::policy::check_record_budget(&projected, true)?;
        } else if self.kind == "smart-fast-mirror-folder-create" {
            s.check_pool_admitted(id)?;
            require(
                !super::pool_busy(id) && !s.has_active_job(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let fname = params["name"]
                .as_str()
                .filter(|v| crate::storage::valid_name(v))
                .ok_or_else(|| invalid("invalid folder name"))?;
            require(layout.folders.len() < 1024, "folder limit reached")?;
            require(
                !layout
                    .folders
                    .iter()
                    .any(|f| f.name == fname && f.retained_until.is_none()),
                "folder name is taken",
            )?;
            let raw_ssd: Vec<String> =
                serde_json::from_value(params["ssdSide"].clone()).map_err(invalid)?;
            let raw_hdd: Vec<String> =
                serde_json::from_value(params["hddSide"].clone()).map_err(invalid)?;
            let ssd_side = super::policy::validate_raw_members(&raw_ssd)?;
            let hdd_side = super::policy::validate_raw_members(&raw_hdd)?;
            let mut all_members = ssd_side.clone();
            all_members.extend(hdd_side.iter().cloned());
            let policy = super::policy::LayoutPolicy {
                recipe: super::policy::Recipe::FastMirror {
                    ssd_side: ssd_side.clone(),
                    hdd_side: hdd_side.clone(),
                },
                scope: super::policy::DiskScope::Exact {
                    members: all_members,
                },
                media: super::policy::MediaFilter::Any,
                cache: None,
            };
            let active: BTreeSet<String> = layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            let retired: BTreeSet<String> = layout
                .retired
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            if let Err(refusals) = super::policy::validate_policy(
                &policy,
                &active,
                &retired,
                super::policy::ValidationMode::CreateOrModify,
            ) {
                return Err(invalid(
                    refusals
                        .first()
                        .map(|r| r.message.as_str())
                        .unwrap_or("invalid FastMirror policy"),
                ));
            }
            let mut ssd_avail = Vec::with_capacity(ssd_side.len());
            for g in &ssd_side {
                let m = layout
                    .members
                    .iter()
                    .find(|m| &m.records_guid == g)
                    .ok_or_else(|| invalid("unknown SSD member"))?;
                require(
                    detect_member_media(m) == super::preview::MediaKind::Ssd,
                    &format!(
                        "Disk {} is not an SSD and cannot be assigned to the Fast mirror SSD side",
                        m.disk.model
                    ),
                )?;
                let (_, free) = super::provision::report(id, m)?;
                let space = super::placement::Space {
                    free_extents: free,
                    ..super::provision::blank_space(m)
                };
                ssd_avail.push(super::placement::available(&space)? * super::placement::EXTENT);
            }
            let mut hdd_avail = Vec::with_capacity(hdd_side.len());
            for g in &hdd_side {
                let m = layout
                    .members
                    .iter()
                    .find(|m| &m.records_guid == g)
                    .ok_or_else(|| invalid("unknown HDD member"))?;
                require(
                    detect_member_media(m) == super::preview::MediaKind::Hdd,
                    &format!(
                        "Disk {} is not an HDD and cannot be assigned to the Fast mirror HDD side",
                        m.disk.model
                    ),
                )?;
                let (_, free) = super::provision::report(id, m)?;
                let space = super::placement::Space {
                    free_extents: free,
                    ..super::provision::blank_space(m)
                };
                hdd_avail.push(super::placement::available(&space)? * super::placement::EXTENT);
            }
            let req_side = params["sideBytes"].as_u64().unwrap_or(0);
            let side_bytes = if req_side == 0 {
                super::preview::fast_mirror_auto_side_bytes(&ssd_avail, &hdd_avail)
            } else {
                req_side
            };
            require(
                ((256 << 20)..=super::preview::MAX_FAST_MIRROR_SIDE_BYTES).contains(&side_bytes)
                    && side_bytes.is_multiple_of(super::placement::EXTENT),
                "FastMirror sideBytes must be an extent-aligned size between 256 MiB and 64 TiB",
            )?;
            let (_aligned, ssd_lv_bytes, hdd_lv_bytes) = super::preview::fast_mirror_leg_bytes(
                side_bytes,
                ssd_side.len(),
                hdd_side.len(),
            )
            .ok_or_else(|| invalid("invalid FastMirror side size for selected disk counts"))?;
            require(
                ssd_avail.iter().all(|&a| a >= ssd_lv_bytes),
                "not enough free space on one of the selected SSDs (after recovery reserve)",
            )?;
            require(
                hdd_avail.iter().all(|&a| a >= hdd_lv_bytes),
                "not enough free space on one of the selected HDDs (after recovery reserve)",
            )?;
            let mut trial = s.admission_ledger()?;
            let j_mib = trial.default_journal_mib;
            trial.admit_fast_mirror(
                format!("{id}:plan-fm:fast-mirror"),
                super::ledger::FastMirrorCharge {
                    pool: id.to_owned(),
                    home_id: "plan-fm".into(),
                    integrity_mappings: 2,
                    journal_mib: j_mib,
                },
            )?;
            super::policy::check_record_budget(&layout, true)?;
        } else if self.kind == "smart-fast-mirror-replace" {
            s.check_pool_admitted(id)?;
            require(
                !super::pool_busy(id) && !s.has_other_job(id)? && !s.fast_mirror_fills(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let home_id = params["homeId"]
                .as_str()
                .filter(|v| super::policy::valid_home_id(v))
                .ok_or_else(|| invalid("invalid FastMirror homeId"))?;
            let side = params["side"]
                .as_str()
                .filter(|v| *v == "ssd" || *v == "hdd")
                .ok_or_else(|| invalid("side must be 'ssd' or 'hdd'"))?;
            let fm = layout
                .fast_mirrors
                .iter()
                .find(|f| f.home_id == home_id)
                .ok_or_else(|| invalid("unknown FastMirror home"))?;
            let raw_rep: Vec<String> =
                serde_json::from_value(params["replacementMembers"].clone()).map_err(invalid)?;
            let rep = super::policy::validate_raw_members(&raw_rep)?;
            require(!rep.is_empty(), "select at least 1 replacement disk")?;
            let surviving = if side == "ssd" {
                &fm.hdd_side
            } else {
                &fm.ssd_side
            };
            require(
                rep.is_disjoint(surviving),
                "replacement disk cannot overlap the surviving Fast mirror side",
            )?;
            let want_media = if side == "ssd" {
                super::preview::MediaKind::Ssd
            } else {
                super::preview::MediaKind::Hdd
            };
            for g in &rep {
                let m = layout
                    .members
                    .iter()
                    .find(|m| &m.records_guid == g)
                    .ok_or_else(|| invalid("unknown replacement member"))?;
                require(
                    detect_member_media(m) == want_media,
                    &format!(
                        "Replacement disk {} has wrong media type for Fast mirror {side} side",
                        m.disk.model
                    ),
                )?;
            }
            super::ssd_tier::rebuilds_in_place(fm, side, &rep)?;
            match s.fast_mirror_replacement(id)? {
                // It is given up first, and md is asked after that.
                Some(open) => require(
                    open.home_id == home_id && open.side == side,
                    "another side of a Fast mirror is being replaced",
                )?,
                None => super::ssd_tier::verify_degraded_fast_mirror_for_replace(
                    id,
                    fm,
                    side,
                    params["loseNewer"] == true,
                )?,
            }
            if fm.saves_on.is_some() {
                super::readiness::require_closed(id, &layout, Some(&fm.fs_uuid))?;
            }
        } else if self.kind == "smart-fast-mirror-one-side" {
            s.check_pool_admitted(id)?;
            super::one_side::review(s, id, &layout, fast_mirror(&layout, params)?, params)?;
        } else if self.kind == "smart-cache-replace" {
            s.check_pool_admitted(id)?;
            require(!s.has_active_job(id)?, "pool has pending maintenance")?;
            let spec = super::cache_replace::review(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"replacement":spec}),
            );
        } else if self.kind == "smart-cache-attach" {
            s.check_pool_admitted(id)?;
            require(
                !super::pool_busy(id) && !s.has_active_job(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let home_id = params["homeId"]
                .as_str()
                .filter(|v| super::policy::valid_home_id(v))
                .ok_or_else(|| invalid("invalid cache origin homeId"))?;
            super::ssd_tier::check_cacheable(&layout, home_id)?;
            let (_, origin, _) = super::ssd_tier::resolve_cache_origin(id, home_id, &layout)?;
            require(
                !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.origin_uuid == origin),
                "origin already cached",
            )?;
            if let Some(ps) = layout.parity_sets.iter().find(|p| p.home_id == home_id) {
                s.check_parity_admitted(id, home_id)?;
                require(
                    ps.state == super::records::ParitySetState::Ready,
                    "cannot attach SSD cache to a parity set that is not Ready",
                )?;
            }
            require(
                !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == home_id),
                "SSD cache is already attached to this home",
            )?;
            let mode: super::policy::CacheMode =
                serde_json::from_value(params["mode"].clone()).map_err(invalid)?;
            if mode == super::policy::CacheMode::WriteBack {
                require(
                    super::policy::writeback_cache_enabled(),
                    "Write-back SSD cache is gated off until qualification passes",
                )?;
            }
            let raw_ssds: Vec<String> =
                serde_json::from_value(params["cacheMembers"].clone()).map_err(invalid)?;
            let ssds = super::policy::validate_raw_members(&raw_ssds)?;
            require(
                !ssds.is_empty() && ssds.len() <= 2,
                "SSD cache requires 1 or 2 SSDs",
            )?;
            if mode == super::policy::CacheMode::WriteBack {
                require(
                    ssds.len() == 2,
                    "Write-back SSD cache strictly requires 2 mirrored SSDs",
                )?;
            }
            super::cache_replace::check_free(&layout, &origin, &ssds)?;
            for g in &ssds {
                let m = layout
                    .members
                    .iter()
                    .find(|m| &m.records_guid == g)
                    .ok_or_else(|| invalid("unknown cache SSD member"))?;
                require(
                    detect_member_media(m) == super::preview::MediaKind::Ssd,
                    &format!(
                        "Disk {} is not an SSD and cannot be used for SSD cache",
                        m.disk.model
                    ),
                )?;
            }
            let cache_bytes = params["cacheBytes"]
                .as_u64()
                .unwrap_or(256 * 1024 * 1024)
                .max(64 * 1024 * 1024);
            let block_bytes = params["blockSizeBytes"]
                .as_u64()
                .map(|v| v as u32)
                .unwrap_or(super::policy::DEFAULT_CACHE_BLOCK_BYTES);
            let mut ledger = s.admission_ledger()?;
            let j_mib = ledger.default_journal_mib;
            let origin_int = layout
                .parity_sets
                .iter()
                .find(|ps| ps.home_id == home_id)
                .map(|ps| ps.members.len())
                .unwrap_or(0);
            let blocks = cache_bytes
                .checked_div(u64::from(block_bytes.max(65536)))
                .unwrap_or(1)
                .max(1);
            ledger.admit_cache(
                format!("{id}:{home_id}:cache"),
                super::ledger::CacheAttachmentCharge {
                    pool: id.to_owned(),
                    home_id: home_id.to_owned(),
                    width: ssds.len(),
                    integrity_mappings: if ssds.len() >= 2 { 2 } else { 0 },
                    cache_blocks: blocks,
                    journal_mib: j_mib,
                    origin_integrity_mappings: origin_int,
                    writeback: mode == super::policy::CacheMode::WriteBack,
                },
            )?;
        } else if matches!(self.kind, "smart-cache-detach" | "smart-cache-discard") {
            require(
                self.kind == "smart-cache-detach" || params["discard"] == "Discard cached files",
                "confirm that files in the cache can be lost",
            )?;
            s.check_pool_admitted(id)?;
            require(
                !super::pool_busy(id) && !s.has_active_job(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let home_id = params["homeId"]
                .as_str()
                .filter(|v| super::policy::valid_home_id(v))
                .ok_or_else(|| invalid("invalid cache homeId"))?;
            require(
                layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == home_id),
                "no SSD cache is attached to this home",
            )?;
            let _ = super::ssd_tier::resolve_cache_origin(id, home_id, &layout)?;
            if let Some(ps) = layout.parity_sets.iter().find(|p| p.home_id == home_id) {
                s.check_parity_admitted(id, home_id)?;
                require(
                    ps.state == super::records::ParitySetState::Ready,
                    "cannot attach SSD cache to a parity set that is not Ready",
                )?;
            }
            if self.kind == "smart-cache-discard"
                && let Some(ca) = layout
                    .cache_attachments
                    .iter()
                    .find(|c| c.home_id == home_id && !c.exclusively_write_through())
                && !super::ssd_tier::can_be_given_up(id, ca, &layout)
            {
                return Err(super::ssd_tier::may_hold_files());
            }
        } else if self.kind == "smart-parity-folder-create" {
            s.check_pool_admitted(id)?;
            require(
                !s.admission_ledger()?
                    .parity_quarantined_pools
                    .contains_key(id),
                "pool parity sets are quarantined by admission fence; refusing parity folder creation",
            )?;
            require(
                !super::pool_busy(id) && !s.has_active_job(id)?,
                "pool is busy with another operation; retry once idle",
            )?;
            let fname = params["name"]
                .as_str()
                .filter(|v| crate::storage::valid_name(v))
                .ok_or_else(|| invalid("invalid folder name"))?;
            require(layout.folders.len() < 1024, "folder limit reached")?;
            require(
                !layout
                    .folders
                    .iter()
                    .any(|f| f.name == fname && f.retained_until.is_none()),
                "folder name is taken",
            )?;
            let raw_members: Vec<String> =
                serde_json::from_value(params["members"].clone()).map_err(invalid)?;
            let members = super::policy::validate_raw_members(&raw_members)?;
            let policy = super::policy::LayoutPolicy {
                recipe: super::policy::Recipe::Parity { p: 1 },
                scope: super::policy::DiskScope::Exact {
                    members: members.clone(),
                },
                media: super::policy::MediaFilter::Any,
                cache: None,
            };
            let active: BTreeSet<String> = layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            let retired: BTreeSet<String> = layout
                .retired
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            if let Err(refusals) = super::policy::validate_policy(
                &policy,
                &active,
                &retired,
                super::policy::ValidationMode::CreateOrModify,
            ) {
                return Err(invalid(
                    refusals
                        .into_iter()
                        .map(|r| r.message)
                        .collect::<Vec<_>>()
                        .join("; "),
                ));
            }
            let matching = layout.parity_sets.iter().rev().find(|ps| {
                !layout.home_given_up(&ps.fs_uuid)
                    && ps
                        .members
                        .iter()
                        .map(|pm| pm.member_guid.clone())
                        .collect::<BTreeSet<_>>()
                        == members
            });
            if let Some(ps) = matching {
                require(
                    ps.state == super::records::ParitySetState::Ready,
                    "recover the existing parity set first",
                )?;
                super::parity::session::writable(&s.journal, id, ps)?;
            }
            let automatic = params["useAvailable"] == true
                || (matching.is_none() && params.get("memberBytes").is_none());
            let mut projected = layout.clone();
            if let Some(ps) = matching.filter(|_| !automatic) {
                projected.folders.push(super::records::Folder {
                    id: "00000000000000000000000000000000".into(),
                    name: fname.to_owned(),
                    area: ps.fs_uuid.clone(),
                    subvolume_id: 256,
                    subvolume_uuid: "00000000-0000-0000-0000-000000000001".into(),
                    retained_until: None,
                    retained_from: None,
                    previous_versions: None,
                    snapshots: Vec::new(),
                    grants: Vec::new(),
                });
                super::policy::check_record_budget(&projected, true)?;
            } else {
                let journal_mib = parse_journal_mib(params)?;
                let mut available = Vec::new();
                for guid in &members {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == guid)
                        .ok_or_else(|| invalid("missing pool member"))?;
                    let (_, free) = super::provision::report(id, m)?;
                    let space = super::placement::Space {
                        free_extents: free,
                        ..super::provision::blank_space(m)
                    };
                    available.push(super::placement::available(&space)? * super::placement::EXTENT);
                }
                let member_bytes = if automatic {
                    require(
                        params.get("memberBytes").is_none(),
                        "choose automatic or fixed size",
                    )?;
                    let bytes =
                        super::parity_capacity::equal_member_bytes(available.iter().copied());
                    require(bytes > 0, "not enough free space for another parity set")?;
                    automatic_member_bytes = Some(bytes);
                    bytes
                } else {
                    params["memberBytes"]
                        .as_u64()
                        .ok_or_else(|| invalid("missing memberBytes for new parity set"))?
                };
                require(
                    ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES).contains(&member_bytes)
                        && member_bytes.is_multiple_of(super::placement::EXTENT),
                    "invalid parity member size",
                )?;
                require(
                    available.iter().all(|free| *free >= member_bytes),
                    "not enough free space on one of the selected disks (after recovery reserve)",
                )?;
                let budget = s.host_budget()?;
                budget.require_room(members.len(), super::ledger::NO_PARITY)?;
                let mut probe_ledger = s.admission_ledger()?;
                let live_rescue = super::ledger::reconcile_host_rescue_ledger()?;
                for (rk, rv) in live_rescue {
                    probe_ledger.mappings.entry(rk).or_insert(rv);
                }
                probe_ledger.admit_slices(
                    format!("{id}:00000000000000000000000000000000:steady"),
                    super::ledger::MappingEntry {
                        pool: id.to_owned(),
                        home_id: "00000000000000000000000000000000".into(),
                        role: super::ledger::MappingRole::Initialising,
                        journal_mib,
                        count: members.len(),
                    },
                )?;
                let stub_members = members
                    .iter()
                    .map(|g| super::records::ParityMember {
                        absent: Default::default(),
                        member_guid: g.clone(),
                        lv_uuid: "000000-0000-0000-0000-0000-0000-000000".into(),
                        dm_uuid: "CRYPT-INTEGRITY-00000000000000000000000000000000".into(),
                        provided_data_sectors: member_bytes / 512,
                        sector_size: 4096,
                        tag_size: 4,
                        journal_size: u64::from(journal_mib) << 20,
                        verified: true,
                    })
                    .collect();
                projected.parity_sets.push(super::records::ParitySet {
                    home_id: "00000000000000000000000000000000".into(),
                    policy,
                    md_uuid: "00000000:00000000:00000000:00000000".into(),
                    fs_uuid: "00000000-0000-0000-0000-000000000000".into(),
                    data_offset_sectors: 262_144,
                    chunk_bytes: super::parity::RAID5_CHUNK_BYTES,
                    member_bytes,
                    members: stub_members,
                    state: super::records::ParitySetState::Ready,
                    extra_tiers: vec![],
                    ready: None,
                    marks: super::checksums::chosen(),
                });
                projected.folders.push(super::records::Folder {
                    id: "00000000000000000000000000000000".into(),
                    name: fname.to_owned(),
                    area: "00000000-0000-0000-0000-000000000000".into(),
                    subvolume_id: 256,
                    subvolume_uuid: "00000000-0000-0000-0000-000000000001".into(),
                    retained_until: None,
                    retained_from: None,
                    previous_versions: None,
                    snapshots: Vec::new(),
                    grants: Vec::new(),
                });
                super::policy::check_record_budget(&projected, true)?;
            }
        } else if self.kind == "smart-parity-expand" {
            let growth = params["members"]
                .is_null()
                .then(|| automatic_growth(s, id, &layout))
                .transpose()?;
            let params = growth.as_ref().unwrap_or(params);
            let home_id = params["homeId"]
                .as_str()
                .filter(|v| super::policy::valid_home_id(v))
                .ok_or_else(|| invalid("missing or invalid homeId"))?;
            let ps = layout
                .parity_sets
                .iter()
                .find(|p| p.home_id == home_id)
                .ok_or_else(|| invalid("unknown parity set"))?;
            require(
                ps.supports_spanning(),
                "Spanning is supported for single-parity (1-disk) sets only; double-parity sets keep uniform 2-disk protection",
            )?;
            require(
                ps.state == super::records::ParitySetState::Ready,
                "parity set must be Ready before expanding",
            )?;
            require(
                !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == home_id),
                "Cannot expand a parity set while an SSD cache is attached; detach the cache first",
            )?;
            require(
                super::parity::reshape::pending_job(&s.journal, id)?.is_none(),
                "Cannot expand a parity set while a parity reshape job is active",
            )?;
            let raw_members: Vec<String> =
                serde_json::from_value(params["members"].clone()).map_err(invalid)?;
            let selected = super::policy::validate_raw_members(&raw_members)?;
            require(
                (2..=6).contains(&selected.len()),
                "spanned tier requires 2 disks (RAID1 mirror) or 3 to 6 disks (RAID5 parity)",
            )?;
            let mut available = Vec::with_capacity(selected.len());
            for guid in &selected {
                let m = layout
                    .members
                    .iter()
                    .find(|m| &m.records_guid == guid)
                    .ok_or_else(|| invalid("unknown pool member for spanned tier"))?;
                let (_, free) = super::provision::report(id, m)?;
                let space = super::placement::Space {
                    free_extents: free,
                    ..super::provision::blank_space(m)
                };
                available.push(super::placement::available(&space)? * super::placement::EXTENT);
            }
            let req_bytes = params["memberBytes"].as_u64().unwrap_or(0);
            let member_bytes = if req_bytes == 0 {
                super::parity_capacity::equal_member_bytes(available.iter().copied())
            } else {
                req_bytes
            };
            require(
                ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES).contains(&member_bytes)
                    && member_bytes.is_multiple_of(super::placement::EXTENT),
                "invalid spanned tier member size",
            )?;
            require(
                available.iter().all(|&a| a >= member_bytes),
                "not enough free space on one of the selected disks (after recovery reserve)",
            )?;
            let budget = s.host_budget()?;
            budget.require_room(
                selected.len(),
                "This server can't give Protected folders more space.",
            )?;
            let dir = super::parity::mount_path(id, home_id);
            require(
                super::linux::mounted(&dir, &ps.fs_uuid, 5)?,
                "parity set must be mounted before expanding",
            )?;
            chosen_growth = growth;
        } else if self.kind == "smart-parity-evacuate" {
            let home_id = params["homeId"]
                .as_str()
                .filter(|v| super::policy::valid_home_id(v))
                .ok_or_else(|| invalid("missing or invalid homeId"))?;
            let tier_index = params["tierIndex"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| invalid("missing tierIndex"))?;
            require(
                tier_index >= 1,
                "Tier 0 is the primary tier and cannot be evacuated; only extra tiers (tier >= 1) can be removed",
            )?;
            let ps = layout
                .parity_sets
                .iter()
                .find(|p| p.home_id == home_id)
                .ok_or_else(|| invalid("unknown parity set"))?;
            require(
                ps.extra_tiers.iter().any(|t| t.tier_index == tier_index),
                "unknown extra tier on parity set",
            )?;
            let dir = super::parity::mount_path(id, home_id);
            require(
                super::linux::mounted(&dir, &ps.fs_uuid, 5)?,
                "parity set must be mounted before evacuating a tier",
            )?;
            let usage = super::linux::command("btrfs", &["device", "usage", "-b", &dir])?;
            let parsed = super::parity::span::parse_device_usage_allocated(&usage)?;
            let target_dev = super::parity::span::tier_md_path(id, home_id, tier_index);
            let target_real = std::fs::canonicalize(&target_dev)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(target_dev);
            let mut target_alloc = None;
            let mut rem_unalloc = Vec::new();
            for (dev, (alloc, unalloc)) in parsed {
                let real = std::fs::canonicalize(&dev)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(dev);
                if real == target_real {
                    target_alloc = Some(alloc);
                } else {
                    rem_unalloc.push(unalloc);
                }
            }
            let alloc = target_alloc
                .ok_or_else(|| invalid("target tier device missing from btrfs device usage"))?;
            super::parity::span::preflight_evacuate_space(alloc, &rem_unalloc)?;
        } else if self.kind == "smart-parity-set-reshape" {
            super::parity::reshape::plan(s, id, &layout, params, String::new())?;
        } else if self.kind == "smart-parity-set-scrub" {
            let home = params["homeId"]
                .as_str()
                .ok_or_else(|| invalid("missing homeId"))?;
            let ps = super::pool_check::checkable_set(&layout, home)?;
            require(
                ps.state == super::records::ParitySetState::Ready,
                "unknown or non-ready parity set",
            )?;
            let dir = super::parity::mount_path(id, home);
            require(
                super::linux::mounted(&dir, &ps.fs_uuid, 5)?,
                "parity set must be mounted with its recorded filesystem UUID before scrub",
            )?;
        } else if self.kind == "smart-pool-calibrate-disks" {
            require(
                !layout.members.is_empty(),
                "pool has no active disks to calibrate",
            )?;
            require(
                !super::pool_busy(id),
                "pool is busy with another operation; retry calibration once idle",
            )?;
            for ps in &layout.parity_sets {
                require(
                    ps.state == super::records::ParitySetState::Ready,
                    "cannot calibrate disks while a parity set is unhealthy, frozen, or initialising",
                )?;
                super::parity::session::writable(&s.journal, id, ps)?;
            }
            for m in &layout.members {
                let vg_name = super::provision::vg(id, m);
                require(
                    !super::linux::is_probe_stuck(&m.disk.by_id)
                        && !super::linux::is_probe_stuck(&vg_name),
                    "calibration unavailable: a previous probe on a pool disk is still stuck in kernel I/O",
                )?;
            }
            require(
                !s.has_active_job(id)?,
                "cannot calibrate disks while an allocation job is active",
            )?;
        } else if self.kind == "smart-parity-set-maintenance" {
            // Guided maintenance for frozen parity sets.
            let home = params["homeId"]
                .as_str()
                .ok_or_else(|| invalid("missing homeId"))?;
            let action = params["action"].as_str().ok_or_else(|| {
                invalid("missing maintenance action (evidence or rebuild-and-verify)")
            })?;
            require(
                matches!(action, "evidence" | "rebuild-and-verify"),
                "unsupported maintenance action",
            )?;
            let ps = layout
                .parity_sets
                .iter()
                .find(|ps| ps.home_id == home)
                .ok_or_else(|| invalid("unknown parity set"))?;
            if action == "rebuild-and-verify" {
                require(
                    params["confirm"].as_str() == Some(home),
                    "owner confirmation (confirm == homeId) required for guided rebuild",
                )?;
                match ps.state {
                    super::records::ParitySetState::Frozen => {}
                    super::records::ParitySetState::Ready => {
                        return Err(invalid(
                            "parity set is already Ready; use smart-parity-set-scrub for routine verification",
                        ));
                    }
                    super::records::ParitySetState::DirtyDegraded => {
                        return Err(invalid(
                            "parity set is dirty-degraded and cannot be verified online by sync_action=check; replace the failed disk, or copy the files you need and delete the pool",
                        ));
                    }
                    super::records::ParitySetState::Initialising => {
                        return Err(invalid("parity set is still initialising"));
                    }
                }
                let ev_path = format!("pools/{id}/parity-maintenance-evidence-{home}");
                require(
                    s.journal.exists(&ev_path)?,
                    "capture diagnostic evidence first before guided rebuild",
                )?;
                let ev: serde_json::Value = s.journal.single(&ev_path)?;
                require(
                    ev["pool"].as_str() == Some(id)
                        && ev["homeId"].as_str() == Some(home)
                        && ev["revisionDigest"].as_str() == Some(head.revision.digest.as_str()),
                    "diagnostic evidence is stale or belongs to a different revision; recapture evidence first",
                )?;
            }
        } else if self.kind == "smart-folder-device-change" {
            let area_id = if let Some(fid) = params["folder"].as_str() {
                layout
                    .folders
                    .iter()
                    .find(|f| f.id == fid && f.retained_until.is_none())
                    .ok_or_else(|| invalid("unknown live folder"))?
                    .area
                    .as_str()
            } else {
                params["area"]
                    .as_str()
                    .ok_or_else(|| invalid("missing folder or area"))?
            };
            let area = layout
                .areas
                .iter()
                .find(|a| a.fs_uuid == area_id)
                .ok_or_else(|| invalid("unknown area"))?;
            super::live_change::uncached(&layout, area_id)?;
            // Check all folders on the area (live and retained siblings) and require sole owner.
            let all_folders: Vec<&super::Folder> = layout
                .folders
                .iter()
                .filter(|f| f.area == area_id)
                .collect();
            let live_folders: Vec<&super::Folder> = all_folders
                .iter()
                .copied()
                .filter(|f| f.retained_until.is_none())
                .collect();
            require(
                all_folders.len() == 1 && live_folders.len() == 1,
                "native device change requires a single live folder with no live or retained siblings on this area — use live cutover or offline conversion",
            )?;
            if let Some(fid) = params["folder"].as_str() {
                require(
                    live_folders[0].id == fid,
                    "folder does not exclusively own this area",
                )?;
            }
            // Check dedicated-home cap (including live `/run` rescue RAM) when promoting an Auto home to Exact.
            if area.exclusive_folder.is_none() {
                let mut trial_ledger = s.admission_ledger()?;
                trial_ledger.admit_dedicated_home_with_live_rescue(
                    super::ledger::DedicatedHomeEntry {
                        pool: id.to_owned(),
                        home_id: area_id.to_owned(),
                        folder_id: live_folders[0].id.clone(),
                    },
                )?;
            }
            let raw_target: Vec<String> =
                serde_json::from_value(params["members"].clone()).map_err(invalid)?;
            let target_members = super::policy::validate_raw_members(&raw_target)?;
            // Refuse reusing any disk that has a pending LV reclaim for this area.
            let reclaim_path = format!("pools/{id}/reclaim-ledger");
            if s.journal.exists(&reclaim_path)? {
                let reclaim: super::live_change::ReclaimLedger = s.journal.single(&reclaim_path)?;
                let lv_name = format!("a{area_id}");
                require(
                    !reclaim
                        .entries
                        .iter()
                        .any(|e| e.lv_name == lv_name && target_members.contains(&e.disk_guid)),
                    "cannot attach or reuse a disk while LV reclaim is still pending for this area",
                )?;
            }
            let current_members: BTreeSet<String> = area.legs.iter().cloned().collect();
            let current_policy = area.policy.clone().unwrap_or_else(|| {
                super::policy::LayoutPolicy::from_stage_a_area(area.preset, area.legs.len())
            });
            let target_recipe = if let Some(tc) = params.get("targetCopies") {
                let n = tc
                    .as_u64()
                    .filter(|&v| v == 2 || v == 3)
                    .ok_or_else(|| invalid("targetCopies must be 2 or 3"))?;
                super::policy::Recipe::Copies { n: n as u8 }
            } else {
                super::live_change::spread(&current_policy.recipe, target_members.len())
            };
            let target_policy = super::policy::LayoutPolicy {
                recipe: target_recipe,
                scope: super::policy::DiskScope::Exact {
                    members: target_members.clone(),
                },
                ..current_policy.clone()
            };
            let active: BTreeSet<String> = layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            let retired: BTreeSet<String> = layout
                .retired
                .iter()
                .map(|m| m.records_guid.clone())
                .collect();
            if let Err(refusals) = super::policy::validate_policy(
                &target_policy,
                &active,
                &retired,
                super::policy::ValidationMode::CreateOrModify,
            ) {
                return Err(invalid(
                    refusals
                        .into_iter()
                        .map(|r| r.message)
                        .collect::<Vec<_>>()
                        .join("; "),
                ));
            }
            require(
                !area.striped(),
                "Move the folder to another area to use different disks.",
            )?;
            let dev_plan = super::live_change::plan_native_device_change(
                area_id,
                &current_policy,
                &current_members,
                &target_policy,
                &target_members,
            )?;
            super::disk_move::check(
                id,
                &layout,
                area,
                &dev_plan.add_members,
                dev_plan.target_data_profile.starts_with("raid1"),
            )?;
            // Enforce record budget on both intermediate union-of-legs (using u64::MAX upper bound) and final layout.
            let union_legs: Vec<String> = current_members.union(&target_members).cloned().collect();
            let mut intermediate = layout.clone();
            if let Some(a) = intermediate.areas.iter_mut().find(|a| a.fs_uuid == area_id) {
                for g in &union_legs {
                    a.devices
                        .entry(g.clone())
                        .or_insert_with(|| super::records::Device {
                            devid: u64::MAX,
                            uuid: "00000000-0000-0000-0000-000000000000".into(),
                            bytes: u64::MAX,
                        });
                }
                a.legs = union_legs;
                a.policy = Some(target_policy.clone());
                a.exclusive_folder = Some(live_folders[0].id.clone());
            }
            super::policy::check_record_budget(&intermediate, true)?;
        } else if self.kind.starts_with("smart-folder-") {
            super::folders::validate(self.kind, &layout, params)?;
        }
        if owner || self.kind == "smart-pool-destroy" {
            require(
                params["confirm"] == layout.name,
                "type the pool name to confirm",
            )?;
        }
        let mut plan = json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"interrupted":interrupted});
        if self.kind == "smart-folder-share" {
            let ticket = rewrite::ticket(s, id, params["folder"].as_str().unwrap_or_default())?;
            if !ticket.is_null() {
                if params["replaceAccess"] != true
                    && params["users"].as_array().is_some_and(|a| !a.is_empty())
                {
                    return Err(crate::operation::Refusal(
                        super::audit::OTHER_PEOPLE,
                        "This will replace the access change that is still waiting.".into(),
                    ));
                }
                plan["replacesWaiting"] = ticket;
            }
        }
        if let Some(growth) = chosen_growth {
            plan["growth"] = growth;
        }
        if let Some(bytes) = automatic_member_bytes {
            // Re-review before execution must produce exactly the same geometry.
            plan["automaticMemberBytes"] = json!(bytes);
        }
        if self.kind == "smart-pool-destroy" {
            plan["appStorage"] = super::workloads::review_app_storage(s, id, &layout);
            super::workloads::review_vms(s, &self.state, id, &layout, &mut plan)?;
        }
        if owner {
            if let Some(job) = replacement {
                job.review_loss(&revision, &layout)?;
                plan["cacheReplacement"] = json!(job);
            }
            plan["lossEpoch"] = json!(s.loss_epoch(id)?);
            if s.apart(id)? {
                plan["reunion"] = json!(s.reunion_offers(id)?);
            }
            if layout.members.iter().any(|m| m.luks.is_some()) {
                plan["encryption"] = super::crypto::status(&s.journal, id, &layout.members)?;
            }
        }
        Ok(plan)
    }

    /// The apps that use the folder of a change, or any folder of the pool.
    fn apps(&self, layout: &super::Layout, params: &Value, removed: Option<&str>) -> Vec<String> {
        let folders: Vec<_> = layout
            .folders
            .iter()
            .filter(|f| f.retained_until.is_none())
            .map(|f| f.id.as_str())
            .filter(|id| params["folder"].as_str().is_none_or(|one| one == *id))
            .collect();
        crate::apps::Apps::system(self.state.clone()).using_folders(&folders, removed)
    }

    fn require_unused(
        &self,
        layout: &super::Layout,
        params: &Value,
        removed: Option<&str>,
    ) -> Result<()> {
        let apps = self.apps(layout, params, removed);
        if apps.is_empty() {
            return Ok(());
        }
        Err(crate::operation::Refusal(
            "app-storage",
            format!(
                "Used by {}. Choose another folder in the app's settings or remove the app first.",
                apps.join(", ")
            ),
        ))
    }

    fn requested(s: &Store, pool: &str, layout: &super::Layout, params: &Value) -> Result<People> {
        let (folder, users) = super::readiness::validate(layout, params)?;
        let folder = layout
            .folders
            .iter()
            .find(|f| f.id == folder)
            .ok_or_else(|| invalid("missing folder"))?;
        if let Some(expected) = params.get("expectedIdentity") {
            require(
                params["expectedPoolName"] == layout.name
                    && *expected == super::backup::identity(folder),
                "folder identity changed",
            )?;
            super::readiness::check_enabled(&users)?;
        }
        let editors: Option<BTreeSet<String>> = params
            .get("editors")
            .map(|v| serde_json::from_value(v.clone()).map_err(invalid))
            .transpose()?;
        let awaits_check = awaits_check(s, pool, layout, &folder.area);
        let degraded = layout.home_closed(&folder.area);
        if degraded || awaits_check {
            let had = |name: &str, edit: bool| {
                folder
                    .grants
                    .iter()
                    .any(|g| g.name_at_grant == name && (!edit || g.edit == Some(true)))
            };
            // Only access that shrinks can be recorded while files are read-only.
            require(
                users.values().all(|name| had(name, false))
                    && editors.iter().flatten().all(|name| had(name, true)),
                if layout.home_given_up(&folder.area) {
                    LOST
                } else if degraded {
                    NEEDS_DISK
                } else {
                    AWAITS_CHECK
                },
            )?;
        }
        let issued = s.issued_filter()?;
        let current: Vec<_> = folder
            .grants
            .iter()
            .filter(|g| issued(&folder.id, g))
            .collect();
        let same = match params.get("expectedGrants") {
            Some(expected) => expected == &json!(current),
            None => current.iter().all(|g| {
                users.get(&g.account_uid) == Some(&g.name_at_grant)
                    && (g.edit == Some(true))
                        == editors
                            .as_ref()
                            .is_some_and(|e| e.contains(&g.name_at_grant))
            }),
        };
        if !same
            || params["keepGrants"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| !current.iter().any(|g| id == &g.account_uid))
            })
        {
            return Err(crate::operation::Refusal(
                "share-changed",
                "This share was changed somewhere else. Reload and try again.".into(),
            ));
        }
        let had = current
            .into_iter()
            .map(|g| (g.account_uid.clone(), g.name_at_grant.clone()))
            .collect();
        Ok(People {
            pool: pool.to_owned(),
            layout: layout.clone(),
            folder: folder.clone(),
            users,
            editors,
            had,
            awaits_check,
        })
    }

    /// Closes the folder for everybody, then rewrites its files while other
    /// folders go on. Every way out before the end leaves it closed.
    fn replace_people(
        &self,
        s: Store,
        priority: Option<super::writers::priority::Lease<'static>>,
        plan: &Value,
        folder: &str,
    ) -> Result<(Store, Option<super::writers::priority::Lease<'static>>)> {
        let id = pool(&plan["params"])?;
        let mut closing = plan.clone();
        closing["withdraw"] = json!(true);
        closing["params"] = json!({"pool": id, "folder": folder, "users": [], "principals": {}});
        if plan["withdrawn"].is_null() {
            self.share(s, priority, &closing, folder, &BTreeMap::new())?;
        } else {
            drop(s);
            drop(priority);
        }
        let mut s = Store::for_dispatch(self.mount.clone())?;
        let (revision, layout) = s.ready(id)?;
        let new = Self::requested(&s, id, &layout, &plan["params"])?;
        let home = &new.folder;
        require(!super::home_checking(id, &layout, &home.area), AWAITS_CHECK)?;
        super::readiness::check_enabled(&new.users)?;
        let writers = open_home(&mut s, &revision, &home.area)?;
        drop(s);
        let done = crate::files::edits_ended(&format!("sp-{folder}")).and_then(|()| {
            super::audit::replace_people(id, &layout, home, &new.users, new.editors.as_ref())
        });
        let done = done.and_then(|()| new.check());
        let (mut s, priority) = self.take_again()?;
        let done = done.and_then(|()| {
            let (_, layout) = s.ready(id)?;
            require(layout.folders.contains(home), "folder changed meanwhile")
        });
        if done.is_ok() && new.users.is_empty() {
            s.close_idle(id, &writers)?;
        }
        done?;
        Ok((s, priority))
    }

    /// Others may hold Store for a while, but an open home has to be closed.
    fn take_again(&self) -> Result<(Store, Option<super::writers::priority::Lease<'static>>)> {
        let mut tries = 0;
        loop {
            let taken = super::writers::priority::policy(self.kind)
                .and_then(|turn| Ok((Store::for_dispatch(self.mount.clone())?, turn)));
            tries += 1;
            if taken.is_ok() || tries == 10 || super::writers::cohort::stopping() {
                return taken;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    fn share(
        &self,
        mut s: Store,
        priority: Option<super::writers::priority::Lease<'static>>,
        plan: &Value,
        folder: &str,
        accounts: &BTreeMap<String, String>,
    ) -> Result<Value> {
        let (_, layout) = s.ready(pool(&plan["params"])?)?;
        self.restoring_shares(s, plan, folder, &layout, |s, change| {
            self.change_people(s, priority, plan, accounts, &layout, change)
        })
    }

    /// A failed or interrupted change gives back every share as it was.
    fn restoring_shares(
        &self,
        s: Store,
        plan: &Value,
        folder: &str,
        layout: &super::Layout,
        change_folder: impl FnOnce(Store, &mut super::access::AccessChange) -> Result<Value>,
    ) -> Result<Value> {
        let id = pool(&plan["params"])?;
        // The caller has verified this layout under the same Store lock.
        let mut change = super::access::AccessChange::capture(&s, id, layout, folder)?;
        let _changing = super::access::Changing::begin(id)?;
        // With no earlier access to restore, the witnessed layout alone
        // selects private or fully granted on restart. A live failure still
        // records the rollback before attempting to restore the root ACL.
        let initial = self.kind == "smart-folder-share"
            && plan["withdraw"] != true
            && plan.get("rewriteEpoch").is_none()
            && !plan["replacesWaiting"].is_string()
            && plan["params"]["editors"].is_array()
            && change.shares.is_empty()
            && layout.folders.iter().all(|f| f.grants.is_empty())
            && s.access_change(id)?.is_none();
        let prepare = if initial {
            Ok(())
        } else {
            s.record_access_change(&change)
        };
        let result = prepare.and_then(|()| change_folder(s, &mut change));
        if result.is_ok()
            && change.earlier.is_none()
            && change.shares.is_empty()
            && self.kind == "smart-folder-share"
        {
            return result;
        }
        // The record outlives a failure here and the next refresh or
        // service start settles it.
        if let Err(e) = Store::for_dispatch(self.mount.clone()).and_then(|mut s| {
            if initial {
                s.record_access_change(&change)?;
            }
            s.settle_access_change(&change)
        }) {
            tracing::warn!(pool = id, %e, "shares not restored after an access change");
        }
        result
    }

    /// Other folders of the same home stay shared and writable. Only the
    /// changed folder is withdrawn, and its editors join the running writers.
    fn change_people(
        &self,
        mut s: Store,
        priority: Option<super::writers::priority::Lease<'static>>,
        plan: &Value,
        accounts: &BTreeMap<String, String>,
        layout: &super::Layout,
        change: &mut super::access::AccessChange,
    ) -> Result<Value> {
        use super::writers::cohort::Cohort;
        let params = &plan["params"];
        let id = pool(params)?;
        let folder = params["folder"]
            .as_str()
            .ok_or_else(|| invalid("missing folder"))?;
        let digest = plan_digest(plan);
        let edit = params.get("editors").is_some();
        let home = |layout: &super::Layout| {
            layout
                .folders
                .iter()
                .find(|f| f.id == folder && f.retained_until.is_none())
                .cloned()
                .ok_or_else(|| invalid("missing folder"))
        };
        let reviewed = home(layout)?;
        let area = reviewed.area.clone();
        // Samba drains while its workers may still wait for Store.
        drop(s);
        drop(priority);
        super::readiness::stop(folder)?;
        let fenced = Cohort::lookup_home(id, &area).filter(|c| !c.admitting());
        if fenced.is_some() {
            super::readiness::stop_area_folders(id, &area)?;
        }
        let _priority = super::writers::priority::policy(self.kind)?;
        s = Store::for_dispatch(self.mount.clone())?;
        if let Some(c) = fenced {
            c.retire(&mut s)?;
        }
        // Another folder's writes may have extended the home meanwhile.
        let (base, layout) = s.ready(id)?;
        require(
            home(&layout)? == reviewed,
            "folder changed during withdrawal",
        )?;
        super::readiness::validate(&layout, params)?;
        if let Some(epoch) = plan["rewriteEpoch"].as_u64() {
            super::readiness::check_enabled(accounts)?;
            let revoked = s.revoked_since(epoch)?;
            require(
                accounts.keys().all(|uid| !revoked.contains(uid)),
                "account revoked",
            )?;
        }
        // A first grant and its writer epoch can share a single witnessed
        // layout. Growth, degraded homes and existing writers still use
        // the general transition below.
        let first = edit
            && reviewed.grants.is_empty()
            && plan.get("rewriteEpoch").is_none()
            && layout.local.missing.is_empty()
            && layout.local.opened.is_empty()
            && !layout.home_closed(&area)
            && !super::home_checking(id, &layout, &area)
            && layout.areas.iter().any(|a| a.fs_uuid == area)
            && super::writers::cache_attachment_for_home(&layout, &area).is_none()
            && layout.writer_epoch_for(&area).is_none()
            && Cohort::lookup_all(id).is_empty()
            && super::writers::budget::checked_assess(
                &s,
                id,
                &layout,
                &area,
                opening_charge(),
                0,
                &Default::default(),
            )? == super::writers::Capacity::Ready;
        let (next, r) = if first {
            let c = s.begin_writers_with(&base, &area, |s| {
                s.check_writer_home(&base, &area, &layout)?;
                s.check_loss(id)?;
                let (verified, revision) =
                    s.set_folder_access(&base, *layout, accounts, params, &digest, Some(&area))?;
                Ok((revision, Some(Box::new(verified))))
            })?;
            super::pause("access-change");
            super::failpoint("access-change")?;
            let next = c.validate(&s)?;
            c.prepare_folder(&s, &home(&next)?)?;
            (*next, c.revision.clone())
        } else {
            let (next, r) = s.set_folder_access(&base, *layout, accounts, params, &digest, None)?;
            super::pause("access-change");
            super::failpoint("access-change")?;
            if !Cohort::lookup_all(id).is_empty() {
                super::readiness::advance_writers(&base, &r, &next)?;
                Cohort::advance_pool_heads(id, &r);
            }
            let changed = home(&next)?;
            match Cohort::lookup_home(id, &area) {
                Some(c) => {
                    c.unprepare_folder(folder);
                    if edit {
                        c.prepare_folder(&s, &changed)?;
                    } else if plan["withdraw"] != true {
                        s.close_idle(id, &c)?;
                    }
                    let (r, layout) = s.ready(id)?;
                    (*layout, r)
                }
                None if edit && !super::home_checking(id, &next, &area) => {
                    let c = open_home(&mut s, &r, &area)?;
                    c.prepare_folder(&s, &changed)?;
                    (*c.validate(&s)?, c.revision.clone())
                }
                None => (next, r),
            }
        };
        if plan["withdraw"] == true {
            rewrite::withdrew(&s, id, folder)?;
        } else if plan.get("rewriteEpoch").is_some() {
            super::readiness::check_enabled(accounts)?;
        }
        s.publish(&r, &next, folder, accounts)?;
        change.earlier = None;
        change.shares.remove(folder);
        if change.shares.is_empty() && self.kind == "smart-folder-share" {
            if s.access_change(id)?.is_some() {
                s.clear_access_change(id)?;
            }
        } else {
            s.record_access_change(change)?;
        }
        Ok(json!({"pool":id,"folder":folder,"readOnly":!edit}))
    }

    /// Changes that work while folders of the pool are open for editing.
    fn beside_writers(&self) -> bool {
        matches!(
            self.kind,
            "smart-folder-share"
                | "smart-folder-snapshot"
                | "smart-folder-snapshot-policy-set"
                | "smart-folder-snapshot-delete"
                | "smart-folder-create"
                | "smart-folder-delete"
                | "smart-folder-restore-deleted"
                | "smart-folder-purge-deleted"
                | "smart-folder-accept-conversion"
                | "smart-pool-area-create"
                | "smart-pool-disk-add"
                | "smart-pool-disk-replace"
                | "smart-parity-expand"
                | "smart-parity-set-create"
                | "smart-unsafe-folder-create"
                | "smart-parity-folder-create"
                | "smart-fast-mirror-folder-create"
                | "smart-folder-device-change"
                | "smart-pool-schedule-set"
                | "smart-pool-audit"
                | "smart-cache-attach"
                | "smart-cache-replace"
                | "smart-cache-detach"
                | "smart-cache-discard"
                | "smart-fast-mirror-replace"
                | "smart-fast-mirror-one-side"
                | "smart-parity-set-scrub"
                | "smart-pool-scrub"
                | "smart-pool-grow"
                | "smart-pool-destroy"
        )
    }

    /// Changes that work beside a folder that no repair brings back. They leave
    /// its disks and what is left of it alone.
    fn beside_lost(&self) -> bool {
        self.moves_folder() && self.kind != "smart-folder-accept-conversion"
            || matches!(
                self.kind,
                "smart-folder-snapshot-policy-set"
                    | "smart-folder-snapshot-delete"
                    | "smart-pool-area-create"
                    | "smart-pool-grow"
                    | "smart-parity-expand"
                    | "smart-parity-folder-create"
                    | "smart-unsafe-folder-create"
                    | "smart-fast-mirror-folder-create"
            )
    }

    /// Closes homes that stayed open although nobody edits them any more, if
    /// this change needs them closed. A folder the server still uses is found
    /// before that, so that everything can go on as it was.
    fn close_homes(&self, s: &mut Store, id: &str, reviewed: &Value) -> Result<bool> {
        if reviewed["layout"].is_null()
            || self.beside_writers()
            || matches!(
                self.kind,
                "smart-pool-adjudicate" | "smart-pool-job-control"
            )
        {
            return Ok(false);
        }
        let layout = s.verified_layout(id)?;
        if super::activation::degraded(&layout) || !homes_idle(id, &layout) {
            return Ok(false);
        }
        super::readiness::require_closed(id, &layout, None)?;
        super::readiness::stop_pool(id)?;
        for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
            super::readiness::release_folder(&layout, f)?;
        }
        super::writers::cohort::Cohort::retire_all(id, s)?;
        Ok(true)
    }

    /// Changes people make while others use the pool.
    fn everyday(&self) -> bool {
        matches!(
            self.kind,
            "smart-folder-share"
                | "smart-folder-snapshot"
                | "smart-folder-snapshot-policy-set"
                | "smart-folder-snapshot-delete"
                | "smart-folder-create"
                | "smart-pool-schedule-set"
        )
    }

    /// Into Recently deleted, back, or out of it for good. No folder in use
    /// has to close for the last two.
    fn moves_folder(&self) -> bool {
        matches!(
            self.kind,
            "smart-folder-delete"
                | "smart-folder-restore-deleted"
                | "smart-folder-purge-deleted"
                | "smart-folder-accept-conversion"
        )
    }

    /// Closes one folder and records it as deleted. Until the record is
    /// written nothing but its share has changed, and `share` gives that back.
    fn delete_folder(
        &self,
        mut s: Store,
        priority: Option<super::writers::priority::Lease<'static>>,
        plan: &Value,
        folder: &str,
        layout: &super::Layout,
        change: &mut super::access::AccessChange,
    ) -> Result<Value> {
        use super::writers::cohort::Cohort;
        let id = pool(&plan["params"])?;
        super::folders::validate(self.kind, layout, &plan["params"])?;
        let find = |l: &super::Layout| l.folders.iter().find(|f| f.id == folder).cloned();
        let reviewed = find(layout).ok_or_else(|| invalid("missing folder"))?;
        if crate::cloud::copying(&format!("smart:{folder}")) {
            return Err(crate::operation::Refusal(
                "smart-folder-busy",
                "An off-site copy is saving the files in this folder. Nothing was changed. Try again when the copy has finished, or cancel it in Settings.".into(),
            ));
        }
        super::readiness::require_closed(id, layout, Some(folder))?;
        // Samba drains while its workers may still wait for Store.
        drop(s);
        drop(priority);
        super::readiness::await_files(folder, std::time::Duration::from_secs(10))?;
        super::pause("folder-delete-close");
        super::readiness::stop(folder)?;
        super::pause("folder-delete-unmount");
        super::readiness::release_folder(layout, &reviewed)?;
        let _priority = super::writers::priority::policy(self.kind)?;
        s = Store::for_dispatch(self.mount.clone())?;
        let (base, layout) = s.ready(id)?;
        let mut now = find(&layout);
        if let Some(f) = &mut now {
            // An automatic snapshot may have been taken meanwhile.
            f.snapshots.clone_from(&reviewed.snapshots);
        }
        require(
            now.as_ref() == Some(&reviewed),
            "folder changed during withdrawal",
        )?;
        self.require_unused(&layout, &plan["params"], None)?;
        super::pause("folder-delete-commit");
        s.record_folder(&base, &layout, self.kind, plan)?;
        super::pause("folder-delete-recorded");
        change.earlier = None;
        change.shares.remove(folder);
        // The folder is deleted now, so nothing below may report a failure.
        let mut finish = || -> Result<()> {
            s.advance_live(&base)?;
            s.record_access_change(change)?;
            super::readiness::forget_export(folder)?;
            if let Some(c) = Cohort::lookup_home(id, &reviewed.area) {
                c.unprepare_folder(folder);
                s.close_idle(id, &c)?;
            }
            Ok(())
        };
        if let Err(e) = finish() {
            tracing::warn!(%folder, %e, "deleted folder not fully put away");
        }
        Ok(json!({"pool":id}))
    }

    // Use normal access checks, including the on-disk ACL audit, after
    // adoption. Never copy foreign grant epochs into the local decision.
    fn restore_share(&self, pool: &Value, access: &Value, folder: &Value) -> Result<()> {
        let mut users = BTreeMap::new();
        let mut editors = Vec::new();
        for p in folder["people"]
            .as_array()
            .ok_or_else(|| invalid("missing accounts"))?
        {
            let uid = p["uid"]
                .as_str()
                .ok_or_else(|| invalid("missing account"))?;
            let name = p["name"]
                .as_str()
                .ok_or_else(|| invalid("missing account"))?;
            users.insert(uid.to_owned(), name.to_owned());
            if p["edit"] == true {
                editors.push(name);
            }
        }
        require(!users.is_empty(), "no restored accounts")?;
        super::readiness::check_enabled(&users)?;
        let id = pool.as_str().ok_or_else(|| invalid("missing pool"))?;
        let name = folder["identity"]["name"]
            .as_str()
            .ok_or_else(|| invalid("missing folder"))?;
        super::names::restore(
            id,
            name,
            folder["share"]
                .as_str()
                .ok_or_else(|| invalid("missing share"))?,
        )?;
        let mut params = json!({
            "pool":pool, "folder":folder["identity"]["id"],
            "expectedIdentity":folder["identity"], "expectedPoolName":access["name"],
            "users":users.values().collect::<Vec<_>>(), "principals":users,
            "expectedGrants":[], "previousVersions":folder["previousVersions"]
        });
        if !editors.is_empty() {
            params["editors"] = json!(editors);
        }
        Self::new("smart-folder-share", &self.mount, &self.state)
            .run_now(&params)
            .map(drop)
    }

    fn perform(&self, plan: &Value, progress: &ProgressFn) -> Result<Value> {
        self.perform_with_turn(plan, progress, None)
    }

    fn perform_with_turn(
        &self,
        plan: &Value,
        progress: &ProgressFn,
        mut turn: Option<tokio::sync::MutexGuard<'static, ()>>,
    ) -> Result<Value> {
        use std::time::{Duration, Instant};
        // Declare the guard first so the store lock drops before the guard reopens it.
        let mut pending_guard = PendingJobCacheGuard::new(&self.mount);
        let mut stopped = super::workloads::Stopped::none(&self.mount);
        let mut priority = super::writers::priority::policy(self.kind)?;
        let mut s = if priority.is_some() {
            Store::for_dispatch(self.mount.clone())?
        } else if self.kind == "smart-pool-disk-replace" {
            let (store, guard) =
                wait_for_replacement(Duration::from_secs(3600), Some(progress), |end| {
                    let left = || end.saturating_duration_since(Instant::now());
                    let mut journal = super::journal::Journal::take(
                        self.mount.clone(),
                        false,
                        left().min(Duration::from_secs(3)),
                    )?;
                    // Never wait for the queue while holding the journal. An app
                    // already taking its turn may need the journal to finish.
                    let guard = crate::apps::backup::CHANGE
                        .try_lock()
                        .map_err(|_| super::unavailable(super::BUSY))?;
                    replacement_ready(pool(&plan["params"])?)?;
                    journal.hush(left().min(Duration::from_secs(2)))?;
                    Ok((Store::load(journal)?, guard))
                })?;
            turn = Some(guard);
            store
        } else {
            Store::open(self.mount.clone())?
        };
        progress("checking-smart-pool");
        if self.kind == "smart-pool-import" {
            require(
                self.review(&s, &plan["params"])? == *plan,
                super::PLAN_CHANGED,
            )?;
            let mut result = super::adoption::perform(&mut s, plan)?;
            drop(s);
            drop(priority);
            if result["unshared"].is_null()
                && let Some(access) = plan["params"].get("restoredAccess")
            {
                let mut skipped = Vec::new();
                for folder in access["folders"].as_array().into_iter().flatten() {
                    if let Err(e) =
                        self.restore_share(&plan["params"]["revision"]["pool"], access, folder)
                    {
                        tracing::warn!(%e,"imported folder left unshared");
                        skipped.push(&folder["identity"]["name"]);
                    }
                }
                result["unshared"] = json!(skipped);
            }
            return Ok(result);
        }
        if self.kind == "smart-pool-create" {
            require(
                plan["installation"] == s.installation(),
                "installation changed",
            )?;
            s.check_new_name(plan["request"]["name"].as_str().unwrap_or_default())?;
            progress("preparing-disks");
            let revision = s.provision(&self.state, plan)?;
            progress("checking-areas");
            s.activate(&revision.pool, false)?;
            return Ok(json!(revision));
        }
        let params = &plan["params"];
        let id = pool(params)?;
        if self.kind == super::again::KIND {
            require(self.review(&s, params)? == *plan, super::PLAN_CHANGED)?;
            return super::again::begin(s, &self.mount, &self.state, id, plan);
        }
        let changing = (!self.everyday() && !self.moves_folder())
            .then(|| super::silent_disk::Changing::begin(id));
        let mut current = self.review(&s, params)?;
        let mut reviewed = plan.clone();
        if let Some(fields) = reviewed.as_object_mut() {
            fields.remove("apps");
            fields.remove("outage");
            fields.remove("damaged");
            fields.remove("caches");
            fields.remove("stops");
        }
        require(
            current == reviewed
                || (self.kind == "smart-parity-set-scrub" && same_scrub(&reviewed, &current))
                || ((self.everyday() || self.moves_folder()) && same_folder(plan, &current))
                || (self.kind == "smart-pool-grow"
                    && ["params", "steps"].iter().all(|k| plan[k] == current[k])),
            super::PLAN_CHANGED,
        )?;
        if (self.kind == "smart-pool-disk-replace" || turn.is_some()) && replacement_stopping() {
            return Err(super::unavailable(super::BUSY));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "cancel-fast-mirror" {
            let _lease = super::acquire_pool_lease(id, self.kind)?;
            let layout = s.verified_layout(id)?;
            let mut job = super::ssd_tier::FastMirrorCreateJob::pending(&s, id)?
                .ok_or_else(|| invalid(super::PLAN_CHANGED))?;
            require(
                plan["revision"] == json!(s.history(id)?.tip())
                    && plan["creation"] == json!(job)
                    && job.cancellable(&layout),
                super::PLAN_CHANGED,
            )?;
            job.phase = super::ssd_tier::FastMirrorCreatePhase::Cancelling;
            s.journal
                .replace(&format!("pools/{id}/fast-mirror-create-job"), &Some(&job))?;
            drop(priority);
            super::activation::resume_later();
            super::pause("fast-mirror-cancel");
            job.finish_cancel(&mut s, &layout)?;
            return Ok(json!({"pool":id}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "cancel-folder-copy" {
            return super::returned::cancel(id, params, true);
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "stop-growing" {
            // The growth needs the lock to put away what it prepared.
            require(
                super::expand::stop(&mut s, id)?,
                "This can't be stopped any more. It is about to finish.",
            )?;
            drop(s);
            drop(priority);
            let start = std::time::Instant::now();
            while super::pool_busy(id) {
                require(
                    start.elapsed() < std::time::Duration::from_secs(300),
                    "It is still stopping. Look again in a few minutes.",
                )?;
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            return Ok(json!({"pool":id}));
        }
        if current["beside"] == true {
            use super::parity::reshape::live;
            live::Plan::new(params, &plan_digest(plan))?.start(&s.journal, id)?;
            drop(s);
            drop(priority);
            live::spawn(&self.mount, id)?;
            return Ok(json!({"pool":id}));
        }
        if self.kind == "smart-pool-job-control"
            && matches!(
                params["action"].as_str(),
                Some("resume-reshape" | "cancel-reshape")
            )
        {
            use super::parity::reshape::{self, live};
            let job = reshape::pending_job(&s.journal, id)?;
            if live::controls(&s.journal, id, job.as_ref())? {
                if params["action"] == "cancel-reshape" {
                    live::request_cancel(&s.journal, id)?;
                } else {
                    live::retry(&s.journal, id)?;
                }
                drop(s);
                drop(priority);
                if !super::pool_busy(id) {
                    live::spawn(&self.mount, id)?;
                }
                return Ok(json!({"pool":id}));
            }
        }
        // Growing changes the head under this same lock. Replan before
        // taking a replacement lease or recording private volumes. Never
        // silently accept different steps, devices or allocation sizes.
        if matches!(
            self.kind,
            "smart-pool-disk-replace" | "smart-fast-mirror-folder-create" | "smart-parity-expand"
        ) {
            let grew = match s.prime_writers(id) {
                Ok(grew) => grew,
                Err(e) => {
                    tracing::warn!(pool = id, error = %e, "skipping speculative writer growth");
                    // A previous home may have grown, or the extension may
                    // have committed before its readback failed.
                    current["revision"] != json!(s.history(id)?.tip())
                }
            };
            if grew {
                let next = self.review(&s, params)?;
                current["revision"] = next["revision"].clone();
                current["layout"] = next["layout"].clone();
                require(current == next, super::PLAN_CHANGED)?;
            }
        }
        // The Fast mirror half goes first. What it copies can take hours, and the
        // rest of the pool goes on meanwhile.
        if self.kind == "smart-pool-disk-replace"
            && let Ok(layout) = serde_json::from_value(current["layout"].clone())
            && let Some(request) = half_request(id, &layout, params)
        {
            let half = Self::new("smart-fast-mirror-replace", &self.mount, &self.state);
            let reviewed = half.review(&s, &request)?;
            require(
                reviewed["revision"] == current["revision"],
                "pool changed before the repair of its Fast mirror",
            )?;
            without_workloads(id, &current["steps"])?;
            drop(s);
            drop(priority);
            let more = super::MoreParts::after_refill(id);
            half.perform_with_turn(&reviewed, progress, turn.take())?;
            turn = Some(more.take_turn()?);
            if replacement_stopping() {
                return Err(super::unavailable(super::BUSY));
            }
            (s, priority) = self.take_again()?;
            let next = self.review(&s, params)?;
            require(
                same_beside_half(&current, &next, &request),
                "The Fast mirror is repaired. The pool changed meanwhile. Review the replacement for the other folders again.",
            )?;
            current = next;
        }
        // An interrupted removal keeps the folders closed for saving, also when
        // the cache is no longer in the layout. Finish it as at a restart.
        if self.kind == "smart-pool-disk-replace"
            && let Some(job) = s.cache_detach_job(id)?
        {
            let lease = super::acquire_pool_lease(id, self.kind)?;
            pending_guard.arm(id);
            s.activate(id, false)?;
            pending_guard.refresh_with(&s);
            drop(lease);
            require(
                s.cache_detach_job(id)?.is_none(),
                "Replacement has not started. The SSD cache could not be fully removed. Restart the server, then try again. If the SSD is failing, shut down the server and disconnect it first.",
            )?;
            let next = self.review(&s, params)?;
            require(
                same_without_cache(&current, &next, &job.home_id)
                    || same_without_cache(&current, &next, ""),
                "The SSD cache is off. The pool changed. Review the replacement again.",
            )?;
            current = next;
        }
        // Drain each affected cache with the ordinary durable detach job.
        // Never start copying until its handoff and guarded cleanup have finished.
        if self.kind == "smart-pool-disk-replace" {
            let layout: super::Layout =
                serde_json::from_value(current["layout"].clone()).map_err(invalid)?;
            let source = params["member"].as_str().unwrap_or_default();
            for home in super::parity::rebuild::cached(&layout, source) {
                let detach = Self::new("smart-cache-detach", &self.mount, &self.state);
                let request = json!({"pool":id,"homeId":home});
                let reviewed = detach.review(&s, &request)?;
                require(
                    reviewed["revision"] == current["revision"],
                    "pool changed before cache removal",
                )?;
                drop(s);
                drop(priority);
                detach.perform(&reviewed, progress).map_err(|e| {
                    invalid(format!("Replacement has not started. Check the SSD cache and reconnect any missing cache disks before trying again. The cache may contain the newest files. {}", e.1))
                })?;
                (s, priority) = self.take_again()?;
                let next = self.review(&s, params)?;
                require(
                    same_without_cache(&current, &next, &home),
                    "The SSD cache is off. The pool changed. Review the replacement again.",
                )?;
                current = next;
            }
        }
        if self.kind == "smart-pool-destroy"
            && super::writers::cohort::Cohort::lookup_all(id)
                .iter()
                .any(|c| c.hosts_workloads())
        {
            let layout: super::Layout =
                serde_json::from_value(current["layout"].clone()).map_err(invalid)?;
            super::readiness::require_closed(id, &layout, None)?;
            drop(s);
            drop(priority);
            stopped.stop(id)?;
            (s, priority) = self.take_again()?;
            let next = self.review(&s, params)?;
            require(
                same_without_cache(&current, &next, ""),
                "The pool changed while its apps and VMs stopped. Nothing was erased. Review it again.",
            )?;
            current = next;
        }
        let current = if self.close_homes(&mut s, id, &current)? {
            let closed = self.review(&s, params)?;
            require(
                ["layout", "steps"].iter().all(|k| closed[k] == current[k]),
                super::PLAN_CHANGED,
            )?;
            closed
        } else {
            current
        };
        let mut plan = &current;
        let closed;
        let _live;
        // Native replacement changes only the homes in the reviewed steps.
        // The parity worker withdraws each set at its turn, including when
        // there are no native steps. Neither needs a pool-wide stop.
        if self.kind == "smart-pool-disk-replace"
            && plan["steps"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(|s| s.get("Reconfigure").is_some()))
        {
            let _changing = super::access::Changing::begin(id)?;
            let layout: super::Layout =
                serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
            let steps: Vec<super::jobs::Step> =
                serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
            for step in &steps {
                if let super::jobs::Step::Reconfigure { area, .. } = step {
                    super::readiness::require_closed(id, &layout, Some(area))?;
                }
            }
            without_workloads(id, &plan["steps"])?;
            _live = super::topology::borrow_mounts(&s, id, &steps)
                .map_err(|e| {
                    tracing::info!(pool=id,%e,"replacing the disk with the folders closed");
                })
                .ok();
            if _live.is_none() {
                for step in &steps {
                    let super::jobs::Step::Reconfigure { area, .. } = step else {
                        continue;
                    };
                    if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, area) {
                        require(!c.hosts_workloads(), WRITERS_ACTIVE_REFUSAL)?;
                        require(
                            c.close_admission()?,
                            "Someone is still saving files. Wait a moment and try again.",
                        )?;
                        s.close_folders(id, || {
                            super::readiness::stop_replacing(id, &layout, area)
                        })?;
                        require(
                            !super::pool_busy_for_others(id),
                            super::writers::CHANGED_MEANWHILE,
                        )?;
                        c.retire_scope(&mut s, true)?;
                    }
                }
                closed = self.review(&s, params)?;
                require(closed["steps"] == plan["steps"], super::PLAN_CHANGED)?;
                plan = &closed;
            }
        } else if self.kind == "smart-fast-discard" && plan["volumes"].is_null() {
            let live = super::writers::cohort::Cohort::lookup_all(id);
            if !live.is_empty() {
                // Samba drains while its workers may still wait for Store. The
                // refresh must not open the folders again in between: that takes
                // longer than this waits.
                let _changing = super::access::Changing::begin(id)?;
                for c in &live {
                    require(
                        c.close_admission()?,
                        "Someone is still saving files. Wait a moment and try again.",
                    )?;
                }
                drop(s);
                drop(priority);
                super::readiness::stop_pool(id)?;
                (s, priority) = self.take_again()?;
                // The md check already waits for clean headers. Retrying here
                // would keep writers on unrelated pools paused too.
                super::writers::cohort::Cohort::retire_all(id, &mut s)?;
                closed = self.review(&s, params)?;
                require(closed["steps"] == plan["steps"], super::PLAN_CHANGED)?;
                plan = &closed;
            }
        }
        if self.kind == "smart-pool-job-control" {
            if matches!(
                params["action"].as_str(),
                Some("resume-cache-replace" | "abort-cache-replace")
            ) {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                pending_guard.arm(id);
                let abort = params["action"] == "abort-cache-replace";
                let job = super::cache_replace::pending(&s, id)?
                    .ok_or_else(|| invalid("missing replacement"))?;
                if abort {
                    job.cancel(&s, id)?;
                }
                s.activate(id, false)?;
                require(
                    super::cache_replace::pending(&s, id)?.is_none(),
                    "replacement still pending",
                )?;
                let job: super::cache_replace::Job =
                    serde_json::from_value(plan["cacheReplacement"].clone()).map_err(invalid)?;
                let l = s.verified_layout(id)?;
                let original = s.history(id)?.tip().is_some_and(|r| job.original(r, &l));
                require(
                    original == abort,
                    "Cache replacement failed. The original attachment was retained.",
                )?;
                return Ok(json!({"pool":id}));
            }
            if matches!(
                params["action"].as_str(),
                Some("resume-reshape" | "cancel-reshape")
            ) {
                let mut job = super::parity::reshape::pending_job(&s.journal, id)?
                    .ok_or_else(|| invalid("no pending parity change"))?;
                job.retry(&s, id)?;
                if params["action"] == "cancel-reshape" {
                    job.request_cancel(&s, id, s.verified_layout(id)?.as_ref())?;
                }
                super::parity::reshape::spawn(&self.mount, id)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "forget-findings" {
                super::parity::rebuild::forget_findings(&s.journal, id)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "forget-unchecked" {
                super::pool_check::forget_unchecked(&s.journal, id)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "continue-repair" {
                super::parity::rebuild::pending(&s.journal, id)?
                    .ok_or_else(|| invalid("no pending disk repair"))?
                    .resume(&s.journal, id)?;
                super::parity::rebuild::spawn(&self.mount, id)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "leave-disk" {
                // The disk can keep this waiting, and nothing else may wait.
                drop(s);
                drop(priority);
                drop(changing);
                let param = |k: &str| params[k].as_str().unwrap_or_default();
                super::failing::leave(&self.mount, id, param("member"), param("seq"))?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "open-older-copy" {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let layout = s.verified_layout(id)?;
                let fm = fast_mirror(&layout, params)?;
                super::ssd_tier::open_older_copy(id, fm, &layout, &s.journal)?;
                s.activate(id, false)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "copy-retired-folder" {
                progress("copying-folder");
                drop(s);
                drop(priority);
                return super::returned::copy_folder(&self.mount, id, params);
            }
            if params["action"] == "copy-newer-files" {
                progress("copying-newer-files");
                drop(s);
                drop(priority);
                return super::returned::copy_newer(&self.mount, id, params);
            }
            if params["action"] == "release-newer-files" {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let layout = s.verified_layout(id)?;
                super::returned::release(&s.journal, id, &layout, params)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "discard-provision" {
                s.discard_initial(id)?;
                return Ok(json!({"discarded":id}));
            }
            if params["action"] == "abandon-provision" {
                s.journal.quarantine(id)?;
                return Ok(json!({"abandoned":id,"partialMediaRequiresSeparateErase":true}));
            }
            if params["action"] == "finish-import" {
                let layout = s.verified_layout(id)?;
                super::adoption::finish(&mut s, id, &layout)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "finish-provision" {
                let r = s.finish_provision(id)?;
                s.activate(id, false)?;
                return Ok(json!(r));
            }
            if params["action"] == "cancel" {
                s.cancel_job(
                    id,
                    params["job"].as_str().ok_or_else(|| invalid("no job ID"))?,
                )?;
                if plan["job"]["operation"] == "smart-pool-destroy" {
                    s.activate_at_start(id)?;
                }
            } else {
                // Fence job-resume entry point against quarantined pools.
                s.check_pool_admitted(id)?;
                let job = s.pending_job(id)?;
                let before = s.verified_layout(id).ok();
                if job.as_ref().is_some_and(|j| {
                    j.interrupted_area().is_some() && super::growth::replay_area(j).is_some()
                }) {
                    s.activate_at_start(id)?;
                } else {
                    s.resume_linux(id)?;
                }
                if let Some(job) = job
                    && job.operation == enzimos_server_protocol::SmartOperation::SmartPoolDestroy
                {
                    if let Some(layout) = before {
                        super::workloads::forget_vms(&self.state, id, &layout);
                    }
                    return Ok(json!({"pool":id,"notErased":s.not_erased(&job)?}));
                }
            }
            return Ok(json!({"pool":id}));
        }
        if self.kind == "smart-pool-schedule-set" {
            let days = serde_json::from_value(params["days"].clone()).map_err(invalid)?;
            s.set_schedule(id, days, crate::storage::now())?;
            return s.schedule(id);
        }
        if self.kind == "smart-folder-snapshot-policy-set" {
            let folder = params["folder"].as_str().unwrap_or_default();
            let policy = super::schedule::parse(params)?;
            let clear = params["remove"] == true && policy == Default::default();
            super::schedule::set_policy(&self.state, id, folder, policy)?;
            s.clear_snapshots(id, folder, clear)?;
            return Ok(json!({"pool":id,"folder":folder}));
        }
        if self.kind == "smart-folder-snapshot-delete" {
            s.remove_snapshot(id, params)?;
            return Ok(json!({"pool":id}));
        }
        let base = serde_json::from_value(plan["revision"].clone()).map_err(invalid)?;
        let mut layout: super::Layout =
            serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
        layout.complete(s.local(id, Default::default())?);
        let digest = plan_digest(plan);
        progress(self.kind);
        match self.kind {
            "smart-pool-audit" => {
                drop(s);
                let now = crate::storage::now();
                return Ok(json!(super::audit::scan(&self.mount, &base, &layout, now)?));
            }
            "smart-pool-adjudicate" if s.newest_copy(id)?.is_some() => {
                s.agree_to_copy(id)?;
                super::readiness::refresh_soon(&self.mount);
                return Ok(json!(base));
            }
            "smart-pool-adjudicate" if plan["reunion"].is_object() => {
                let offers = serde_json::from_value(plan["reunion"].clone()).map_err(invalid)?;
                s.agree_to_bring_together(id, offers)?;
                super::readiness::refresh_soon(&self.mount);
                return Ok(json!(base));
            }
            "smart-pool-adjudicate" => {
                // Only the reviewed survivors participate. Keep the existing
                // phase authoritative until the new membership is durable.
                super::crypto::open_members(&s.journal, id, &layout.members)?;
                let h = s.history(id)?;
                if s.survivable(id, &h)? {
                    let excluded = h
                        .head
                        .iter()
                        .flat_map(|d| &d.required)
                        .filter(|m| !layout.members.contains(m))
                        .map(|m| m.records_guid.clone())
                        .collect();
                    if s.only_copy_behind(id)?.is_some() {
                        s.seal_without(id, &excluded)?;
                    }
                    s.release_homes(id, &excluded)?;
                }
                if let Some(job) = super::cache_replace::pending(&s, id)? {
                    pending_guard.arm(id);
                    job.adjudicate(&s, &base, &layout)?;
                }
                let epoch = plan["lossEpoch"].as_str();
                let growth = s.growth_loss(id)?;
                if let Some(loss) = &growth
                    && let Some(head) = &h.head
                    && layout.members != head.required
                {
                    s.verify_survivor(id, loss)?;
                    require(
                        head.required
                            .iter()
                            .filter(|m| m.records_guid != loss.disk)
                            .eq(&layout.members),
                        "review the disks again",
                    )?;
                }
                let decided = s.decide_without(id, &base, &layout, &digest, epoch, true)?;
                if growth.is_some() {
                    s.activate_at_start(id)?;
                }
                return Ok(json!(decided));
            }
            "smart-pool-area-create" | "smart-pool-disk-add" => {
                let _lease = (self.kind == "smart-pool-disk-add")
                    .then(|| super::acquire_pool_lease(id, self.kind))
                    .transpose()?;
                let auto_grow = self.kind == "smart-pool-disk-add"
                    && params["autoGrow"].as_bool().unwrap_or(false);
                let keep_as_spare = params["keepAsSpare"].as_bool().unwrap_or(false);
                if auto_grow && !keep_as_spare {
                    super::expand::confirmed()?;
                    check_autogrow_safety(&s, id, &self.state, false, &layout)?;
                }
                let (op, step) = super::provision::allocation(self.kind, &plan["reservation"])?;
                // Resolve the short-lived credential before recording any work.
                let keys = (self.kind == "smart-pool-disk-add" && layout.members[0].luks.is_some())
                    .then(|| super::crypto::Enrollment::existing(&s.journal, id, &layout.members))
                    .transpose()?;
                let j = s.begin_job(&base, &layout, op, &digest, vec![step])?;
                if let Err(e) =
                    s.run_allocation(&j, Some((&self.state, &plan["reservation"], keys)))
                {
                    if self.kind == "smart-pool-area-create" {
                        s.give_up_area(id)?;
                    } else {
                        s.rollback_enrollment(id)?;
                    }
                    return Err(e);
                }
                s.advance_live(&base)?;
                s.activate(id, false)?;
                if let [super::jobs::Step::NewArea { area, .. }] = j.steps.as_slice() {
                    return Ok(json!({"pool":id, "area":area.fs_uuid}));
                }
                if auto_grow && !keep_as_spare {
                    let post_layout = *s.verified_layout(id)?;
                    super::expand::confirmed()?;
                    check_autogrow_safety(&s, id, &self.state, false, &post_layout)?;
                    let ag_plan = plan_growth(&s, id, &post_layout, keep_as_spare, None)?;
                    if let super::preview::AutoGrowPlan::ExpandParity {
                        home_id,
                        tier_index,
                        kind,
                        members: selected,
                        member_bytes,
                        usable_gain_bytes,
                    } = ag_plan
                    {
                        let ag_digest = super::records::digest(
                            format!("autogrow:{id}:{home_id}:t{tier_index}:{digest}").as_bytes(),
                        );
                        let grown = super::expand::run(
                            &mut s,
                            id,
                            super::expand::Growth {
                                home_id: home_id.clone(),
                                tier_index,
                                kind,
                                members: selected.clone(),
                                member_bytes,
                            },
                            &ag_digest,
                            &mut pending_guard,
                        );
                        let r = match grown {
                            Ok((_, r)) => r,
                            // The new disk is in the pool all the same.
                            Err(e)
                                if [super::keep::TOO_FULL, super::expand::STOPPED]
                                    .contains(&e.0) =>
                            {
                                tracing::warn!(pool = id, %e, "folder not grown onto the new disk");
                                return Ok(json!({"pool": id, "notGrown": e.0}));
                            }
                            Err(e) => return Err(e),
                        };
                        return Ok(json!({
                            "pool": id,
                            "autoGrown": {
                                "homeId": home_id,
                                "tierIndex": tier_index,
                                "kind": kind,
                                "members": selected,
                                "usableGainBytes": usable_gain_bytes,
                                "generation": r.generation,
                            }
                        }));
                    }
                    let why = match ag_plan {
                        super::preview::AutoGrowPlan::UnmatchedTail { .. } => "one-disk",
                        super::preview::AutoGrowPlan::Full { .. } => super::ledger::FULL,
                        _ => "no-protected-folder",
                    };
                    return Ok(json!({"pool":id,"notGrown":why}));
                }
                return Ok(json!({"pool":id}));
            }
            "smart-pool-disk-replace"
                if !super::parity::rebuild::affected(
                    &layout,
                    params["member"].as_str().unwrap_or_default(),
                )
                .is_empty() =>
            {
                pending_guard.arm(id);
                super::parity::rebuild::start(&s, id, &layout, params, &digest)?;
                let steps: Vec<super::jobs::Step> =
                    serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
                if steps
                    .iter()
                    .any(|s| matches!(s, super::jobs::Step::Reconfigure { .. }))
                {
                    let op = serde_json::from_value(plan["operation"].clone()).map_err(invalid)?;
                    s.begin_job(&base, &layout, op, &digest, steps)?;
                    drop(turn);
                    s.resume_linux(id)?;
                }
                pending_guard.refresh_with(&s);
                super::parity::rebuild::spawn(&self.mount, id)?;
                return Ok(json!({"pool":id}));
            }
            "smart-fast-discard" if plan["volumes"].is_array() => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let volumes = serde_json::from_value(plan["volumes"].clone()).map_err(invalid)?;
                let area = params["area"].as_str().unwrap_or_default();
                s.remove_lost_home(&base, &layout, area, &digest, volumes)?;
                if let Err(e) = s.forget_removed_homes(id, &self.state) {
                    tracing::warn!(pool = id, %e, "could not clear removed storage");
                }
                return Ok(json!({"pool":id}));
            }
            "smart-pool-reassign-owners"
            | "smart-fast-discard"
            | "smart-pool-disk-remove"
            | "smart-pool-disk-replace" => {
                let steps = serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
                let op = serde_json::from_value(plan["operation"].clone()).map_err(invalid)?;
                s.begin_job(&base, &layout, op, &digest, steps)?;
                // The recorded job keeps other changes away from this pool. The
                // copy can take hours, and nothing else waits for it.
                if self.kind == "smart-pool-disk-replace" {
                    drop(turn);
                }
            }
            "smart-pool-grow" => {
                // Invalidate free-extent witness and mark pending job before spending extents.
                pending_guard.arm(id);
                if layout.writers_active.is_some() {
                    let area = params["area"].as_str().unwrap_or_default();
                    s.grow_open(&base, &layout, area, super::growth::requested(params)?)?;
                    pending_guard.refresh_with(&s);
                    return Ok(json!({"pool":id}));
                }
                let steps = serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
                s.begin_job(
                    &base,
                    &layout,
                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                    &digest,
                    steps,
                )?;
            }
            "smart-pool-scrub" => {
                drop(s);
                drop(priority);
                return super::pool_check::check_pool(&self.mount, id, &digest, true);
            }
            "smart-pool-destroy" => {
                let writers = super::writers::cohort::Cohort::lookup_all(id);
                require(
                    !writers.iter().any(|c| c.hosts_workloads()),
                    WRITERS_ACTIVE_REFUSAL,
                )?;
                super::readiness::require_closed(id, &layout, None)?;
                let mut closed = Vec::new();
                for c in &writers {
                    if c.close_admission()? {
                        closed.push(c);
                        continue;
                    }
                    for c in closed {
                        super::readiness::stop_area_folders(id, &c.area)?;
                        super::readiness::detach_area_folders(&layout, &c.area)?;
                        c.retire(&mut s)?;
                    }
                    return Err(invalid("files are still being saved"));
                }
                for c in &writers {
                    super::readiness::stop_area_folders(id, &c.area)?;
                    super::readiness::detach_area_folders(&layout, &c.area)?;
                    c.retire(&mut s)?;
                }
                let (base, layout) = s.ready(id)?;
                let job = s.schedule_destroy(&base, &layout, &digest, &layout.name)?;
                if let Err(e) = s.resume_linux(id) {
                    if !s.history(id)?.destroyed {
                        s.cancel_job(id, &job.id)?;
                    }
                    return Err(e);
                }
                super::workloads::forget_vms(&self.state, id, &layout);
                return Ok(json!({"pool":id,"notErased":s.not_erased(&job)?}));
            }
            "smart-folder-preset-set" => {
                let steps = super::conversion::steps(&plan["transfer"], crate::storage::now())?;
                s.begin_job(
                    &base,
                    &layout,
                    enzimos_server_protocol::SmartOperation::SmartFolderPresetSet,
                    &digest,
                    steps,
                )?;
            }
            "smart-folder-share" => {
                let (folder, accounts) = super::readiness::validate(&layout, params)?;
                if let Some(prior) = s.access_change(id)? {
                    s.settle_access_change(&prior)?;
                    return Err(invalid("pool changed, review the change again"));
                }
                let people = Self::requested(&s, id, &layout, params)?;
                drop(s);
                drop(priority);
                let checked = if plan["replacesWaiting"].is_string() {
                    Ok(())
                } else {
                    people.check()
                };
                if checked.as_ref().is_err_and(|e| replaces(e, params)) {
                    people.replacement()?;
                } else {
                    checked.as_ref().map_err(Clone::clone)?;
                }
                (s, priority) = self.take_again()?;
                let (_, layout) = s.ready(id)?;
                require(
                    layout.folders.contains(&people.folder),
                    "folder changed, review the change again",
                )?;
                rewrite::guard(&s, id, params, true)?;
                require(
                    plan["replacesWaiting"] == rewrite::ticket(&s, id, &folder)?,
                    "access change superseded",
                )?;
                if checked.is_err() || plan["replacesWaiting"].is_string() {
                    // Withdrawal clears the grants. Carry only the identities already
                    // checked against the issued grants into the offline rewrite.
                    let mut resolved = plan.clone();
                    let q = &mut resolved["params"];
                    q.as_object_mut().unwrap().remove("keepGrants");
                    q["users"] = json!(accounts.values().collect::<Vec<_>>());
                    q["principals"] = json!(accounts);
                    q["expectedGrants"] = json!([]);
                    super::readiness::validate(&layout, q)?;
                    return rewrite::start(self, s, priority, id, &people.folder, accounts, q);
                }
                return self.restoring_shares(s, plan, &folder, &layout, |s, change| {
                    self.change_people(s, priority, plan, &accounts, &layout, change)
                });
            }
            "smart-folder-delete" => {
                if let Some(prior) = s.access_change(id)? {
                    s.settle_access_change(&prior)?;
                    return Err(invalid("pool changed, review the change again"));
                }
                let folder = params["folder"].as_str().unwrap_or_default();
                let (_, layout) = s.ready(id)?;
                return self.restoring_shares(s, plan, folder, &layout, |s, change| {
                    self.delete_folder(s, priority, plan, folder, &layout, change)
                });
            }
            "smart-folder-restore-deleted"
            | "smart-folder-purge-deleted"
            | "smart-folder-accept-conversion" => {
                s.record_folder(&base, &layout, self.kind, plan)?;
                if let Err(e) = s.advance_live(&base) {
                    tracing::warn!(pool = id, %e, "writers not told about the changed folder");
                }
                return Ok(json!({"pool":id}));
            }
            "smart-parity-set-create" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                // Fence new-slice entry point against full and parity quarantine.
                s.check_pool_admitted(id)?;
                require(
                    !s.admission_ledger()?
                        .parity_quarantined_pools
                        .contains_key(id),
                    "pool parity sets are quarantined by admission fence; refusing new parity set",
                )?;
                let raw_members: Vec<String> =
                    serde_json::from_value(params["members"].clone()).map_err(invalid)?;
                let selected = super::policy::validate_raw_members(&raw_members)?;
                let member_bytes = params["memberBytes"]
                    .as_u64()
                    .ok_or_else(|| invalid("missing memberBytes"))?;
                let j_u64 = params["journalMiB"]
                    .as_u64()
                    .unwrap_or(super::parity::DEFAULT_JOURNAL_BYTES >> 20);
                require(
                    j_u64 == 4 || j_u64 == 8,
                    "unsupported integrity journal size (only 4 MiB and 8 MiB are qualified)",
                )?;
                drop(priority);
                let made = super::create::start(
                    &mut s,
                    &self.mount,
                    id,
                    super::create::New {
                        members: selected.into_iter().collect(),
                        member_bytes,
                        journal_mib: j_u64 as u32,
                        folder: None,
                    },
                    &digest,
                    &mut pending_guard,
                )?;
                let set = made.set;
                return Ok(
                    json!({"pool": id, "homeId": set.home_id, "fsUuid": set.fs_uuid, "mdUuid": set.md_uuid, "generation": made.revision.generation}),
                );
            }
            "smart-unsafe-folder-create" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let fname = params["name"]
                    .as_str()
                    .filter(|v| crate::storage::valid_name(v))
                    .ok_or_else(|| invalid("invalid folder name"))?
                    .to_owned();
                require(
                    params["ackSingleDiskLoss"].as_bool() == Some(true),
                    "explicit single-disk loss acknowledgement is required for an Unsafe folder",
                )?;
                let member_guid = params["member"]
                    .as_str()
                    .ok_or_else(|| invalid("missing member disk"))?
                    .to_owned();
                let bytes = params["bytes"]
                    .as_u64()
                    .ok_or_else(|| invalid("missing initial size bytes"))?;
                let extents = bytes / super::placement::EXTENT;
                let member = layout
                    .members
                    .iter()
                    .find(|m| m.records_guid == member_guid)
                    .ok_or_else(|| invalid("selected disk is not an active member of this pool"))?
                    .clone();
                let fs_uuid = super::provision::guid()?;
                let folder_id = super::nonce()?;
                let lv_name = format!("a{fs_uuid}");
                let job_tag = format!("enz_uc_{folder_id}");
                let vg_name = super::provision::vg(id, &member);
                let lv_path = super::activation::lv_path(id, &member, &fs_uuid);
                let dir = super::activation::path(id, &fs_uuid);
                let policy = super::policy::LayoutPolicy {
                    recipe: super::policy::Recipe::Single,
                    scope: super::policy::DiskScope::Exact {
                        members: BTreeSet::from([member_guid.clone()]),
                    },
                    media: super::policy::MediaFilter::Any,
                    cache: None,
                };
                // Admit dedicated home and persist UnsafeCreateJob before lvcreate.
                let ujob_path = format!("pools/{id}/unsafe-create-job");
                let mut ujob = super::live_change::UnsafeCreateJob {
                    pool: id.to_owned(),
                    fs_uuid: fs_uuid.clone(),
                    folder_id: folder_id.clone(),
                    folder_name: fname.clone(),
                    member_guid: member_guid.clone(),
                    bytes,
                    lv_name: lv_name.clone(),
                    job_tag: job_tag.clone(),
                    lv_uuid: None,
                    phase: super::live_change::UnsafeCreatePhase::Provisioning,
                };
                let mut ledger = s.admission_ledger()?;
                ledger.admit_dedicated_home_with_live_rescue(
                    super::ledger::DedicatedHomeEntry {
                        pool: id.to_owned(),
                        home_id: fs_uuid.clone(),
                        folder_id: folder_id.clone(),
                    },
                )?;
                s.save_admission_ledger(&ledger)?;
                s.journal.replace(&ujob_path, &Some(&ujob))?;
                pending_guard.arm(id);

                let layout_snapshot = layout.clone();
                let mount_clone = self.mount.clone();
                let wait_dur = std::time::Duration::from_secs(20);
                drop(s);
                drop(priority);

                let build_res: Result<(super::records::Area, super::records::Folder)> = (|| {
                    super::linux::mutate_pv(
                        &member,
                        "lvcreate",
                        &[
                            "--wipesignatures",
                            "y",
                            "--yes",
                            "--type",
                            "linear",
                            "-n",
                            &lv_name,
                            "-l",
                            &extents.to_string(),
                            "--addtag",
                            "enz_lv",
                            "--addtag",
                            &job_tag,
                            &vg_name,
                        ],
                    )?;
                    let lv_uuid = super::linux::lvm(
                        "lvs",
                        &[
                            "--noheadings",
                            "-o",
                            "lv_uuid",
                            &format!("{vg_name}/{lv_name}"),
                        ],
                    )?
                    .trim()
                    .to_owned();
                    require(!lv_uuid.is_empty(), "missing lv_uuid for new Unsafe leg")?;
                    ujob.lv_uuid = Some(lv_uuid);
                    {
                        let st = Store::open_wait(mount_clone.clone(), wait_dur)?;
                        st.journal.replace(&ujob_path, &Some(&ujob))?;
                    }
                    super::failpoint("unsafe-folder-after-lv")?;
                    super::linux::command(
                        "mkfs.btrfs",
                        &[
                            "-U",
                            &fs_uuid,
                            "-O",
                            "block-group-tree,squota",
                            "-d",
                            "single",
                            "-m",
                            "dup",
                            &lv_path,
                        ],
                    )?;
                    let mut area = super::records::Area {
                        preset: enzimos_server_protocol::SmartPreset::Fast,
                        fs_uuid: fs_uuid.clone(),
                        legs: vec![member_guid.clone()],
                        devices: Default::default(),
                        policy: Some(policy.clone()),
                        striped: None,
                        exclusive_folder: Some(folder_id.clone()),
                    };
                    let verified = super::activation::probe(id, &layout_snapshot, &area)?;
                    require(
                        verified.status.writable,
                        "new Unsafe filesystem failed profile verification",
                    )?;
                    area.devices = verified.bindings.clone();
                    super::activation::mount_point(&dir)?;
                    verified.mount("subvolid=5", &dir)?;
                    let subvol_path = format!("{dir}/f{folder_id}");
                    super::linux::command("btrfs", &["subvolume", "create", &subvol_path])?;
                    super::linux::command("btrfs", &["filesystem", "sync", &dir])?;
                    let (subvolume_id, subvolume_uuid) = super::folders::identity(&subvol_path)?
                        .ok_or_else(|| invalid("unreadable new Unsafe folder subvolume"))?;
                    ujob.phase = super::live_change::UnsafeCreatePhase::Committing;
                    {
                        let st = Store::open_wait(mount_clone.clone(), wait_dur)?;
                        st.journal.replace(&ujob_path, &Some(&ujob))?;
                    }
                    super::failpoint("unsafe-folder-before-commit")?;
                    let folder = super::records::Folder {
                        id: folder_id.clone(),
                        name: fname.clone(),
                        area: fs_uuid.clone(),
                        subvolume_id,
                        subvolume_uuid,
                        retained_until: None,
                        retained_from: None,
                        previous_versions: None,
                        snapshots: Vec::new(),
                        grants: Vec::new(),
                    };
                    Ok((area, folder))
                })(
                );

                let (area, folder) = match build_res {
                    Ok(pair) => pair,
                    Err(e) => {
                        let cleaned = super::live_change::teardown_aborted_unsafe_create(
                            id,
                            &ujob,
                            &layout_snapshot,
                        );
                        if cleaned.is_ok()
                            && let Ok(mut st) = Store::open_wait(mount_clone, wait_dur)
                        {
                            let _ = st
                                .journal
                                .replace(&ujob_path, &None::<super::live_change::UnsafeCreateJob>);
                            if let Ok(mut l) = st.admission_ledger()
                                && l.release_dedicated_home(&fs_uuid)
                            {
                                let _ = st.save_admission_ledger(&l);
                            }
                            super::store::set_cached_pool_pending_job(
                                id,
                                st.has_active_job(id).unwrap_or(true),
                            );
                        }
                        return Err(e);
                    }
                };

                let mut s = Store::open_wait(self.mount.clone(), wait_dur)?;
                let live_h = s.history(id)?;
                if live_h.tip() != Some(&base) {
                    super::live_change::teardown_aborted_unsafe_create(
                        id,
                        &ujob,
                        &layout_snapshot,
                    )?;
                    s.journal
                        .replace(&ujob_path, &None::<super::live_change::UnsafeCreateJob>)?;
                    let mut l = s.admission_ledger()?;
                    if l.release_dedicated_home(&fs_uuid) {
                        s.save_admission_ledger(&l)?;
                    }
                    super::store::set_cached_pool_pending_job(
                        id,
                        s.has_active_job(id).unwrap_or(true),
                    );
                    return Err(invalid("pool layout changed during Unsafe folder creation"));
                }
                let mut next = layout.clone();
                next.areas.push(area);
                next.folders.push(folder.clone());
                super::policy::check_record_budget(&next, true)?;
                let disks = next
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let r = s.commit(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartFolderCreate,
                    &digest,
                    &next,
                    &disks,
                )?;
                drop(disks);
                s.advance_live(&base)?;
                super::failpoint("unsafe-folder-after-commit")?;
                let _ = super::linux::mutate_pv(
                    &member,
                    "lvchange",
                    &["--deltag", &job_tag, &format!("{vg_name}/{lv_name}")],
                );
                s.journal
                    .replace(&ujob_path, &None::<super::live_change::UnsafeCreateJob>)?;
                super::store::set_cached_pool_pending_job(id, s.has_active_job(id).unwrap_or(true));
                return Ok(json!({
                    "pool": id,
                    "folder": folder.id,
                    "name": folder.name,
                    "area": fs_uuid,
                    "member": member_guid,
                    "preset": "unsafe",
                    "generation": r.generation,
                }));
            }
            "smart-fast-mirror-folder-create" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let fname = params["name"]
                    .as_str()
                    .filter(|v| crate::storage::valid_name(v))
                    .ok_or_else(|| invalid("invalid folder name"))?
                    .to_owned();
                let raw_ssd: Vec<String> =
                    serde_json::from_value(params["ssdSide"].clone()).map_err(invalid)?;
                let raw_hdd: Vec<String> =
                    serde_json::from_value(params["hddSide"].clone()).map_err(invalid)?;
                let ssd_side = super::policy::validate_raw_members(&raw_ssd)?;
                let hdd_side = super::policy::validate_raw_members(&raw_hdd)?;
                let mut ssd_avail = Vec::with_capacity(ssd_side.len());
                for g in &ssd_side {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == g)
                        .ok_or_else(|| invalid("unknown SSD member"))?;
                    require(
                        detect_member_media(m) == super::preview::MediaKind::Ssd,
                        &format!(
                            "Disk {} is not an SSD and cannot be assigned to the Fast mirror SSD side",
                            m.disk.model
                        ),
                    )?;
                    let (_, free) = super::provision::report(id, m)?;
                    let space = super::placement::Space {
                        free_extents: free,
                        ..super::provision::blank_space(m)
                    };
                    ssd_avail.push(super::placement::available(&space)? * super::placement::EXTENT);
                }
                let mut hdd_avail = Vec::with_capacity(hdd_side.len());
                for g in &hdd_side {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == g)
                        .ok_or_else(|| invalid("unknown HDD member"))?;
                    require(
                        detect_member_media(m) == super::preview::MediaKind::Hdd,
                        &format!(
                            "Disk {} is not an HDD and cannot be assigned to the Fast mirror HDD side",
                            m.disk.model
                        ),
                    )?;
                    let (_, free) = super::provision::report(id, m)?;
                    let space = super::placement::Space {
                        free_extents: free,
                        ..super::provision::blank_space(m)
                    };
                    hdd_avail.push(super::placement::available(&space)? * super::placement::EXTENT);
                }
                let req_side = params["sideBytes"].as_u64().unwrap_or(0);
                let side_bytes = if req_side == 0 {
                    super::preview::fast_mirror_auto_side_bytes(&ssd_avail, &hdd_avail)
                } else {
                    req_side
                };
                require(
                    ((256 << 20)..=super::preview::MAX_FAST_MIRROR_SIDE_BYTES)
                        .contains(&side_bytes)
                        && side_bytes.is_multiple_of(super::placement::EXTENT),
                    "FastMirror sideBytes must be an extent-aligned size between 256 MiB and 64 TiB",
                )?;
                let (_aligned, ssd_lv_bytes, hdd_lv_bytes) = super::preview::fast_mirror_leg_bytes(
                    side_bytes,
                    ssd_side.len(),
                    hdd_side.len(),
                )
                .ok_or_else(|| invalid("invalid FastMirror side size for selected disk counts"))?;
                require(
                    ssd_avail.iter().all(|&a| a >= ssd_lv_bytes),
                    "not enough free space on one of the selected SSDs (after recovery reserve)",
                )?;
                require(
                    hdd_avail.iter().all(|&a| a >= hdd_lv_bytes),
                    "not enough free space on one of the selected HDDs (after recovery reserve)",
                )?;
                let home_id = super::nonce()?;
                let folder_id = self.folder_id()?;
                let mut ledger = s.admission_ledger()?;
                let journal_mib = ledger.default_journal_mib;
                let charge_key = format!("{id}:{home_id}:fast-mirror");
                ledger.admit_fast_mirror(
                    charge_key.clone(),
                    super::ledger::FastMirrorCharge {
                        pool: id.to_owned(),
                        home_id: home_id.clone(),
                        integrity_mappings: 2,
                        journal_mib,
                    },
                )?;
                s.save_admission_ledger(&ledger)?;

                let fmjob_path = format!("pools/{id}/fast-mirror-create-job");
                let mut fmjob = super::ssd_tier::FastMirrorCreateJob {
                    pool: id.to_owned(),
                    home_id: home_id.clone(),
                    folder_id: folder_id.clone(),
                    folder_name: fname.clone(),
                    ssd_side: ssd_side.iter().cloned().collect(),
                    hdd_side: hdd_side.iter().cloned().collect(),
                    side_bytes,
                    journal_mib,
                    lv_tag: format!("ezfm-{}", &home_id[..home_id.len().min(12)]),
                    phase: super::ssd_tier::FastMirrorCreatePhase::Allocating,
                    md_uuid: None,
                    fs_uuid: None,
                    exported_sectors: None,
                    subvolume_id: None,
                    subvolume_uuid: None,
                    ssd_progress: None,
                    hdd_progress: None,
                    decided: false,
                };
                s.journal.replace(&fmjob_path, &Some(&fmjob))?;
                pending_guard.arm(id);

                // Release Store and priority before provisioning so Storage queries
                // and maintenance remain responsive while holding the pool lease.
                let members_snapshot = layout.members.clone();
                let mount_clone = self.mount.clone();
                let wait_dur = super::pool_check::STORE_WAIT;

                let prov_res: Result<super::ssd_tier::ProvisionedFastMirror> =
                    super::activation::run_unlocked_fast_mirror_provision(
                        s,
                        priority,
                        || Ok(Store::open_wait(mount_clone.clone(), wait_dur)?.journal),
                        &fmjob_path,
                        &mut fmjob,
                        |phase| {
                            let step = match phase {
                                super::ssd_tier::FastMirrorCreatePhase::Cancelling => {
                                    unreachable!()
                                }
                                super::ssd_tier::FastMirrorCreatePhase::Allocating => {
                                    "allocating-fast-mirror"
                                }
                                super::ssd_tier::FastMirrorCreatePhase::Formatting => {
                                    "formatting-fast-mirror"
                                }
                                super::ssd_tier::FastMirrorCreatePhase::Verifying => {
                                    "verifying-fast-mirror"
                                }
                                super::ssd_tier::FastMirrorCreatePhase::Assembling => {
                                    "assembling-fast-mirror"
                                }
                                super::ssd_tier::FastMirrorCreatePhase::Committing => {
                                    "committing-fast-mirror"
                                }
                            };
                            progress(step);
                        },
                        |job, on_job| {
                            let p = super::ssd_tier::provision_fast_mirror_home(
                                id,
                                job,
                                &members_snapshot,
                                on_job,
                            )?;
                            super::pause("fast-mirror-before-commit");
                            super::failpoint("fast-mirror-before-commit")?;
                            Ok(p)
                        },
                    );
                let prov = match prov_res {
                    Ok(p) => p,
                    Err(e) => {
                        if super::ssd_tier::teardown_aborted_fast_mirror(id, &fmjob, &layout)
                            .is_ok()
                            && let Ok(mut st) = Store::open_wait(mount_clone, wait_dur)
                        {
                            let _ = st.journal.replace(
                                &fmjob_path,
                                &None::<super::ssd_tier::FastMirrorCreateJob>,
                            );
                            if let Ok(mut l) = st.admission_ledger() {
                                l.fast_mirrors.remove(&charge_key);
                                l.dedicated_homes.remove(&home_id);
                                let _ = st.save_admission_ledger(&l);
                            }
                            pending_guard.refresh_with(&st);
                        }
                        return Err(e);
                    }
                };

                let mut s = Store::open_wait(self.mount.clone(), wait_dur)?;
                let live_h = s.history(id)?;
                if live_h.tip() != Some(&base) {
                    if super::ssd_tier::teardown_aborted_fast_mirror(id, &fmjob, &layout).is_ok() {
                        let _ = s
                            .journal
                            .replace(&fmjob_path, &None::<super::ssd_tier::FastMirrorCreateJob>);
                        if let Ok(mut l) = s.admission_ledger() {
                            l.fast_mirrors.remove(&charge_key);
                            l.dedicated_homes.remove(&home_id);
                            let _ = s.save_admission_ledger(&l);
                        }
                    }
                    pending_guard.refresh_with(&s);
                    return Err(invalid("pool layout changed during FastMirror creation"));
                }

                let mut next = layout.clone();
                let fs_uuid = prov.record.fs_uuid.clone();
                next.fast_mirrors.push(prov.record);
                next.folders.push(super::Folder {
                    previous_versions: None,
                    snapshots: vec![],
                    retained_from: None,
                    id: folder_id.clone(),
                    name: fname.clone(),
                    area: fs_uuid.clone(),
                    subvolume_id: prov.subvolume_id,
                    subvolume_uuid: prov.subvolume_uuid,
                    grants: vec![],
                    retained_until: None,
                });
                super::policy::check_record_budget(&next, true)?;
                let disks = next
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let r = match s.commit(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartFolderCreate,
                    &digest,
                    &next,
                    &disks,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        if let Ok(decided) = s.verified_layout(id) {
                            if decided.fast_mirrors.iter().any(|f| f.home_id == home_id) {
                                let _ = s.journal.replace(
                                    &fmjob_path,
                                    &None::<super::ssd_tier::FastMirrorCreateJob>,
                                );
                            } else if super::ssd_tier::teardown_aborted_fast_mirror(
                                id, &fmjob, &decided,
                            )
                            .is_ok()
                            {
                                let _ = s.journal.replace(
                                    &fmjob_path,
                                    &None::<super::ssd_tier::FastMirrorCreateJob>,
                                );
                                if let Ok(mut l) = s.admission_ledger() {
                                    l.fast_mirrors.remove(&charge_key);
                                    l.dedicated_homes.remove(&home_id);
                                    let _ = s.save_admission_ledger(&l);
                                }
                            }
                        }
                        pending_guard.refresh_with(&s);
                        return Err(e);
                    }
                };
                drop(disks);
                s.advance_live(&base)?;
                fmjob.decided = true;
                s.journal
                    .replace(&fmjob_path, &None::<super::ssd_tier::FastMirrorCreateJob>)?;
                follow_home(&s, id, &next, &home_id)?;
                pending_guard.refresh_with(&s);
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "area": fs_uuid,
                    "folder": folder_id,
                    "name": fname,
                    "preset": "superFast",
                    "generation": r.generation,
                }));
            }
            "smart-fast-mirror-replace" => {
                let mut lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let home_id = params["homeId"]
                    .as_str()
                    .filter(|v| super::policy::valid_home_id(v))
                    .ok_or_else(|| invalid("invalid FastMirror homeId"))?
                    .to_owned();
                let side = params["side"]
                    .as_str()
                    .filter(|v| *v == "ssd" || *v == "hdd")
                    .ok_or_else(|| invalid("side must be 'ssd' or 'hdd'"))?
                    .to_owned();
                let fm = layout
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == home_id)
                    .cloned()
                    .ok_or_else(|| invalid("unknown FastMirror home"))?;
                let raw_rep: Vec<String> =
                    serde_json::from_value(params["replacementMembers"].clone())
                        .map_err(invalid)?;
                let rep = super::policy::validate_raw_members(&raw_rep)?;
                let want_media = if side == "ssd" {
                    super::preview::MediaKind::Ssd
                } else {
                    super::preview::MediaKind::Hdd
                };
                for g in &rep {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == g)
                        .ok_or_else(|| invalid("unknown replacement member"))?;
                    require(
                        detect_member_media(m) == want_media,
                        &format!(
                            "Replacement disk {} has wrong media type for Fast mirror {side} side",
                            m.disk.model
                        ),
                    )?;
                }
                let mut base = base;
                let mut layout = layout;
                if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &fm.fs_uuid) {
                    require(c.close_admission()?, "FastMirror writer still executing")?;
                    drop(priority.take());
                    {
                        let _changing = super::access::Changing::begin(id)?;
                        s.close_home_folders(id, &fm.fs_uuid)?;
                    }
                    c.retire(&mut s)?;
                    let super::Assembly::Ready {
                        revision,
                        layout: next_l,
                    } = s.reconcile(id)?
                    else {
                        return Err(invalid("FastMirror writer retirement incomplete"));
                    };
                    base = revision;
                    layout = *next_l;
                }
                let journal_mib = s.admission_ledger()?.default_journal_mib;
                let min_side_bytes = super::ssd_tier::replacement_side_bytes(
                    id,
                    &fm,
                    &side,
                    journal_mib,
                    &layout.members,
                )?;
                let side_bytes = params["sideBytes"]
                    .as_u64()
                    .unwrap_or(min_side_bytes)
                    .max(min_side_bytes);
                let fmrjob_path = format!("pools/{id}/fast-mirror-replace-job");
                let mut fmrjob = super::ssd_tier::FastMirrorReplaceJob {
                    pool: id.to_owned(),
                    home_id: home_id.clone(),
                    side: side.clone(),
                    replacement_members: rep.iter().cloned().collect(),
                    side_bytes,
                    journal_mib,
                    lv_uuids: BTreeMap::new(),
                    lv_tag: format!("ezfmr-{}-{}", &home_id[..12], super::nonce()?),
                    base_txid: base.txid.clone(),
                    base_generation: base.generation,
                    phase: super::ssd_tier::FastMirrorReplacePhase::Allocating,
                    decided: false,
                    in_place: super::ssd_tier::rebuilds_in_place(&fm, &side, &rep)?,
                };
                let stopped = s.fast_mirror_replacement(id)?;
                if stopped.is_some() || super::ssd_tier::held_for_check(id, &fm, &layout) {
                    let opened = super::absence::release(id, &layout, &fm.fs_uuid)
                        .and_then(|()| match stopped {
                            Some(mut old) => {
                                require(
                                    !super::ssd_tier::open_with_new_side(
                                        id,
                                        &fm,
                                        &mut old,
                                        &layout,
                                        &s.journal,
                                        base.generation,
                                    )?,
                                    "The disk that went in before already has all files. The pool goes on with it by itself.",
                                )?;
                                super::ssd_tier::give_up_replacement(
                                    id,
                                    &mut old,
                                    &layout,
                                    &mut |job| s.journal.replace(&fmrjob_path, &Some(job)),
                                )?;
                                s.journal.replace(
                                    &fmrjob_path,
                                    &None::<super::ssd_tier::FastMirrorReplaceJob>,
                                )
                            }
                            None => Ok(()),
                        })
                        .and_then(|()| {
                            let from = if side == "ssd" { "hdd" } else { "ssd" };
                            super::ssd_tier::open_for_rebuild(id, &fm, from, &layout, &s.journal)
                        });
                    super::readiness::refresh_soon(&self.mount);
                    if let Err(e) = opened {
                        super::activation::resume_later();
                        s.activate(id, false)?;
                        return Err(e);
                    }
                }
                if !fmrjob.in_place {
                    super::ssd_tier::check_replacement_targets(id, &fmrjob, &layout.members)?;
                    super::ssd_tier::forget_slow_disk(id, &home_id, &s.journal)?;
                }
                s.journal.replace(&fmrjob_path, &Some(&fmrjob))?;
                if let [new] = rep.iter().collect::<Vec<_>>()[..] {
                    let old = side_of(&fm, &side);
                    s.journal
                        .replace(&format!("pools/{id}/{HALF_MOVED}"), &(old, new))?;
                }
                pending_guard.arm(id);
                drop(priority);
                lease.refill();
                drop(turn);
                let mut started = false;
                let replace_res = super::ssd_tier::check_fast_mirror_replace(
                    id,
                    &fm,
                    &fmrjob,
                    &layout.members,
                    &s.journal,
                    params["loseNewer"] == true,
                )
                .and_then(|()| {
                    started = true;
                    s.unlocked(|away| {
                        super::ssd_tier::rebuild_fast_mirror_side(
                            id,
                            &fm,
                            &mut fmrjob,
                            &layout.members,
                            &mut |job| away.record(&fmrjob_path, &Some(job)),
                        )?;
                        super::ssd_tier::finish_fast_mirror_replace_rebuild(id, &fm, &fmrjob)
                    })
                });
                if let Err(e) = replace_res {
                    let stopping = super::writers::cohort::stopping();
                    let new = super::ssd_tier::FastMirrorReplacePhase::Allocating;
                    if started && !stopping && fmrjob.phase == new {
                        super::ssd_tier::note_failed_rebuild(id, &fmrjob, &layout, &s.journal);
                    }
                    if fmrjob.phase == super::ssd_tier::FastMirrorReplacePhase::Allocating
                        && !super::ssd_tier::replacement_joined_to_parent_md(id, &fmrjob)
                        && super::ssd_tier::teardown_aborted_fast_mirror_replace(
                            id, &fmrjob, &layout,
                        )
                        .is_ok()
                    {
                        let _ = s.end_fast_mirror_replacement(id, &fmrjob.home_id);
                    }
                    super::activation::resume_later();
                    pending_guard.refresh_with(&s);
                    return Err(e);
                }
                let r = cut_over_fast_mirror(&mut s, id, &mut fmrjob, &digest)
                    .inspect_err(|_| super::activation::resume_later())?;
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "side": side,
                    "replacementMembers": rep,
                    "generation": r.generation,
                }));
            }
            "smart-fast-mirror-one-side" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let fm = fast_mirror(&layout, params)?;
                let side = super::one_side::side_to_save_on(&layout, fm, params)?;
                let done = s.set_one_side(id, &fm.home_id, side, &digest)?;
                super::readiness::refresh_soon(&self.mount);
                return Ok(json!({"pool":id,"homeId":fm.home_id,"generation":done.generation}));
            }
            "smart-cache-attach" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let home_id = params["homeId"]
                    .as_str()
                    .filter(|v| super::policy::valid_home_id(v))
                    .ok_or_else(|| invalid("invalid cache origin homeId"))?
                    .to_owned();
                super::ssd_tier::check_cacheable(&layout, &home_id)?;
                let (origin_dev, origin_uuid, mount_dir) =
                    super::ssd_tier::resolve_cache_origin(id, &home_id, &layout)?;
                let mut base = base;
                let mut layout = layout;
                super::readiness::require_closed(id, &layout, Some(&origin_uuid))?;
                if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &origin_uuid) {
                    require(
                        c.close_admission()?,
                        "origin writer still executing before cache attach",
                    )?;
                    let _changing = super::access::Changing::begin(id)?;
                    s.close_home_folders(id, &origin_uuid)?;
                    super::readiness::detach_area_folders(&layout, &origin_uuid)?;
                    c.retire(&mut s)?;
                    let super::Assembly::Ready {
                        revision,
                        layout: next_l,
                    } = s.reconcile(id)?
                    else {
                        return Err(invalid(
                            "origin writer retirement incomplete before cache attach",
                        ));
                    };
                    base = revision;
                    layout = *next_l;
                } else {
                    super::readiness::stop_area_folders(id, &origin_uuid)?;
                    super::readiness::detach_area_folders(&layout, &origin_uuid)?;
                }
                if let Some(ps) = layout.parity_sets.iter().find(|p| p.home_id == home_id) {
                    s.check_parity_admitted(id, &home_id)?;
                    require(
                        ps.state == super::records::ParitySetState::Ready,
                        "cannot attach SSD cache to a parity set that is not Ready",
                    )?;
                }
                let mode: super::policy::CacheMode =
                    serde_json::from_value(params["mode"].clone()).map_err(invalid)?;
                if mode == super::policy::CacheMode::WriteBack {
                    require(
                        super::policy::writeback_cache_enabled(),
                        "Write-back SSD cache is gated off until qualification passes",
                    )?;
                }
                let raw_ssds: Vec<String> =
                    serde_json::from_value(params["cacheMembers"].clone()).map_err(invalid)?;
                let ssds = super::policy::validate_raw_members(&raw_ssds)?;
                for g in &ssds {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == g)
                        .ok_or_else(|| invalid("unknown cache SSD member"))?;
                    require(
                        detect_member_media(m) == super::preview::MediaKind::Ssd,
                        &format!(
                            "Disk {} is not an SSD and cannot be used for SSD cache",
                            m.disk.model
                        ),
                    )?;
                }
                let cache_bytes = params["cacheBytes"]
                    .as_u64()
                    .unwrap_or(256 * 1024 * 1024)
                    .max(64 * 1024 * 1024);
                let block_size_bytes = params["blockSizeBytes"]
                    .as_u64()
                    .map(|v| v as u32)
                    .unwrap_or(super::policy::DEFAULT_CACHE_BLOCK_BYTES);
                let mut ledger = s.admission_ledger()?;
                let journal_mib = ledger.default_journal_mib;
                let ckey = format!("{id}:{home_id}:cache");
                let origin_int = layout
                    .parity_sets
                    .iter()
                    .find(|ps| ps.home_id == home_id)
                    .map(|ps| ps.members.len())
                    .unwrap_or(0);
                let blocks = cache_bytes
                    .checked_div(u64::from(block_size_bytes.max(65536)))
                    .unwrap_or(1)
                    .max(1);
                ledger.admit_cache(
                    ckey.clone(),
                    super::ledger::CacheAttachmentCharge {
                        pool: id.to_owned(),
                        home_id: home_id.clone(),
                        width: ssds.len(),
                        integrity_mappings: if ssds.len() >= 2 { 2 } else { 0 },
                        cache_blocks: blocks,
                        journal_mib,
                        origin_integrity_mappings: origin_int,
                        writeback: mode == super::policy::CacheMode::WriteBack,
                    },
                )?;
                s.save_admission_ledger(&ledger)?;
                let cajob_path = format!("pools/{id}/cache-attach-job");
                let attach_gen = base.generation.saturating_add(1);
                let mut cajob = super::ssd_tier::CacheAttachJob {
                    pool: id.to_owned(),
                    home_id: home_id.clone(),
                    mode,
                    cache_members: ssds.iter().cloned().collect(),
                    cache_bytes,
                    block_size_bytes,
                    journal_mib,
                    lv_tag: format!("ezca-{}-g{}", &home_id[..home_id.len().min(12)], attach_gen),
                    base_txid: base.txid.clone(),
                    base_generation: base.generation,
                    attachment_generation: attach_gen,
                    cache_lv_uuids: std::collections::BTreeMap::new(),
                    decided: false,
                };
                s.journal.replace(&cajob_path, &Some(&cajob))?;
                pending_guard.arm(id);
                let attach_res: Result<super::ssd_tier::CacheAttachmentRecord> = (|| {
                    let rec = super::ssd_tier::provision_and_attach_cache(
                        &mut s,
                        &cajob,
                        &origin_dev,
                        &origin_uuid,
                        &mount_dir,
                        &layout.members,
                    )?;
                    cajob.cache_lv_uuids = rec.cache_lv_uuids.clone();
                    s.journal.replace(&cajob_path, &Some(&cajob))?;
                    super::failpoint("cache-attach-before-commit")?;
                    Ok(rec)
                })(
                );
                let rec = match attach_res {
                    Ok(r) => r,
                    Err(e) => {
                        if super::ssd_tier::teardown_aborted_cache_attach(
                            id,
                            &cajob,
                            &origin_dev,
                            &mount_dir,
                            &layout,
                        )
                        .is_ok()
                        {
                            let _ = s
                                .journal
                                .replace(&cajob_path, &None::<super::ssd_tier::CacheAttachJob>);
                            if let Ok(mut l) = s.admission_ledger() {
                                l.cache_attachments.remove(&ckey);
                                let _ = s.save_admission_ledger(&l);
                            }
                        }
                        super::store::set_cached_pool_pending_job(
                            id,
                            s.has_active_job(id).unwrap_or(true),
                        );
                        return Err(e);
                    }
                };
                let mut next = layout.clone();
                next.cache_attachments.push(rec.clone());
                let disks = next
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let r = s.commit(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                    &digest,
                    &next,
                    &disks,
                )?;
                if !super::writers::cohort::Cohort::lookup_all(id).is_empty() {
                    super::readiness::advance_writers(&base, &r, &next)?;
                    super::writers::cohort::Cohort::advance_pool_heads(id, &r);
                }
                cajob.decided = true;
                s.journal.replace(&cajob_path, &Some(&cajob))?;
                // Failpoint AFTER canonical Finish is durable and BEFORE mounting writable!
                super::failpoint("cache-attach-after-commit-before-mount")?;
                // Mount writable only after canonical Finish is durable on all required members.
                super::parity::session::mount_origin(
                    &s.journal,
                    id,
                    &next,
                    &home_id,
                    false,
                    || super::ssd_tier::mount_cache_home(id, &rec, &origin_dev, &mount_dir, false),
                )?;
                s.journal
                    .replace(&cajob_path, &None::<super::ssd_tier::CacheAttachJob>)?;
                super::store::set_cached_pool_pending_job(
                    id,
                    s.has_active_job(id).unwrap_or(false),
                );
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "mode": mode,
                    "attachmentGeneration": attach_gen,
                    "generation": r.generation,
                }));
            }
            "smart-cache-detach" | "smart-cache-discard" | "smart-cache-replace" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let home_id = params["homeId"]
                    .as_str()
                    .filter(|v| super::policy::valid_home_id(v))
                    .ok_or_else(|| invalid("invalid cache homeId"))?
                    .to_owned();
                let ca = layout
                    .cache_attachments
                    .iter()
                    .find(|c| c.home_id == home_id)
                    .cloned()
                    .ok_or_else(|| invalid("no SSD cache attached to this home"))?;
                let (origin_dev, origin_uuid, mount_dir) =
                    super::ssd_tier::resolve_cache_origin(id, &home_id, &layout)?;
                let mut base = base;
                let mut layout = layout;
                super::readiness::require_closed(id, &layout, Some(&origin_uuid))?;
                if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &origin_uuid) {
                    let _changing = super::access::Changing::begin(id)?;
                    require(
                        if let Some(turn) = priority.as_ref() {
                            c.close_for_maintenance(turn)?
                        } else {
                            c.close_admission()?
                        },
                        "cached writer still executing before cache maintenance",
                    )?;
                    if self.kind == "smart-cache-replace" {
                        drop(s);
                        drop(priority.take());
                        super::readiness::stop_area_folders(id, &origin_uuid)?;
                        s = self.take_again()?.0;
                        require(
                            s.history(id)?.tip() == Some(&base),
                            "cache decision changed during withdrawal",
                        )?;
                    } else {
                        s.close_home_folders(id, &origin_uuid)?;
                    }
                    super::readiness::detach_area_folders(&layout, &origin_uuid)?;
                    c.retire(&mut s)?;
                    let super::Assembly::Ready {
                        revision,
                        layout: next_l,
                    } = s.reconcile(id)?
                    else {
                        return Err(invalid(
                            "cached writer retirement incomplete before cache maintenance",
                        ));
                    };
                    base = revision;
                    layout = *next_l;
                } else {
                    super::readiness::stop_area_folders(id, &origin_uuid)?;
                    super::readiness::detach_area_folders(&layout, &origin_uuid)?;
                }
                if self.kind == "smart-cache-replace" {
                    let spec = super::cache_replace::review(id, &layout, params)?;
                    require(
                        json!(spec) == plan["replacement"],
                        "cache replacement changed",
                    )?;
                    pending_guard.arm(id);
                    drop(priority);
                    return super::cache_replace::start(s, &self.mount, base, layout, spec, digest);
                }
                let cdjob_path = format!("pools/{id}/cache-detach-job");
                let mut cdjob = super::ssd_tier::CacheDetachJob {
                    pool: id.to_owned(),
                    home_id: home_id.clone(),
                    attachment_generation: ca.attachment_generation,
                    base_txid: base.txid.clone(),
                    base_generation: base.generation,
                    phase: super::ssd_tier::CacheDetachPhase::Draining,
                    lv_tag: ca.lv_tag.clone(),
                    cache_members: ca.cache_members.iter().cloned().collect(),
                    cache_lv_uuids: ca.cache_lv_uuids.clone(),
                    decided: false,
                };
                s.journal.replace(&cdjob_path, &Some(&cdjob))?;
                pending_guard.arm(id);

                // Drain with cleaner, suspend, and verify barrier + zero holders; retain detach job if target stays suspended.
                let unassembled = !Path::new(&origin_dev)
                    .try_exists()
                    .map_err(super::unavailable)?;
                // The disks hold everything a write-through cache does, so one that
                // no longer works is taken off without being started again.
                let mut dropped = unassembled;
                let drained = if unassembled {
                    // A write-through cache holds nothing the disks lack.
                    require(
                        ca.exclusively_write_through(),
                        "The SSD cache holds files that aren't on the other disks yet. Reconnect the missing disk, then try again.",
                    )
                } else {
                    super::ssd_tier::drain_and_suspend_cache(
                        id,
                        &ca,
                        &origin_dev,
                        &mount_dir,
                        &layout,
                        &s.journal,
                    )
                    .or_else(|e| {
                        dropped = true;
                        tracing::warn!(pool = id, home = %home_id, %e, "SSD cache not emptied");
                        let refusal = if self.kind != "smart-cache-discard" {
                            Some(e)
                        } else if super::ssd_tier::beyond_reach(id, &ca, &layout) {
                            None
                        } else {
                            Some(super::ssd_tier::may_hold_files())
                        };
                        super::ssd_tier::take_off_failed(
                            id,
                            &ca,
                            &origin_dev,
                            &mount_dir,
                            &layout,
                            &s.journal,
                            refusal,
                        )
                    })
                };
                if let Err(e) = drained {
                    let dm_name = super::ssd_tier::cache_dm_name(id, &home_id);
                    if unassembled
                        || !super::ssd_tier::dm_target_is_suspended(&dm_name).unwrap_or(true)
                    {
                        let _ = s
                            .journal
                            .replace(&cdjob_path, &None::<super::ssd_tier::CacheDetachJob>);
                    }
                    super::store::set_cached_pool_pending_job(
                        id,
                        s.has_active_job(id).unwrap_or(true),
                    );
                    return Err(e);
                }
                super::failpoint("cache-detach-after-suspend-before-handoff")?;

                // Persist CleanHandoff (or keep Bypassed) durably before dmsetup remove or reclaim.
                let disks = layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let (handoff_ca, handoff_rev) = if matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::CleanHandoff { .. }
                        | super::ssd_tier::CacheOwnership::Bypassed { .. }
                ) {
                    (ca.clone(), base.clone())
                } else {
                    let mut handoff_layout = layout.clone();
                    let mut updated_ca = ca.clone();
                    updated_ca.ownership = if dropped {
                        super::ssd_tier::CacheOwnership::Bypassed {
                            attachment_generation: ca.attachment_generation,
                            origin_uuid: ca.origin_uuid.clone(),
                        }
                    } else {
                        super::ssd_tier::CacheOwnership::CleanHandoff {
                            attachment_generation: ca.attachment_generation,
                            origin_uuid: ca.origin_uuid.clone(),
                        }
                    };
                    if let Some(slot) = handoff_layout
                        .cache_attachments
                        .iter_mut()
                        .find(|c| c.home_id == home_id)
                    {
                        *slot = updated_ca.clone();
                    }
                    let h_digest = super::records::digest(
                        format!(
                            "cache-handoff:{}:{}:{}",
                            id, home_id, ca.attachment_generation
                        )
                        .as_bytes(),
                    );
                    let hr = s.commit(
                        id,
                        Some(&base),
                        enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                        &h_digest,
                        &handoff_layout,
                        &disks,
                    )?;
                    if !super::writers::cohort::Cohort::lookup_all(id).is_empty() {
                        super::readiness::advance_writers(&base, &hr, &handoff_layout)?;
                        super::writers::cohort::Cohort::advance_pool_heads(id, &hr);
                    }
                    (updated_ca, hr)
                };
                cdjob.phase = super::ssd_tier::CacheDetachPhase::HandedOff;
                cdjob.decided = true;
                s.journal.replace(&cdjob_path, &Some(&cdjob))?;
                super::failpoint("cache-detach-after-handoff-before-remove")?;

                // Step 3: Remove suspended dm-cache target directly (NEVER resume!) and stop kernel stack fail-closed.
                super::ssd_tier::stop_cache_after_handoff(id, &handoff_ca, &origin_dev)?;
                super::failpoint("cache-detach-after-remove-before-reclaim")?;

                // Step 4: Commit release of attachment from layout BEFORE guarded LV reclaim!
                let mut next = layout.clone();
                next.cache_attachments.retain(|c| c.home_id != home_id);
                let r = s.commit(
                    id,
                    Some(&handoff_rev),
                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                    &digest,
                    &next,
                    &disks,
                )?;
                if !super::writers::cohort::Cohort::lookup_all(id).is_empty() {
                    super::readiness::advance_writers(&handoff_rev, &r, &next)?;
                    super::writers::cohort::Cohort::advance_pool_heads(id, &r);
                }
                cdjob.phase = super::ssd_tier::CacheDetachPhase::Reclaiming;
                s.journal.replace(&cdjob_path, &Some(&cdjob))?;
                super::failpoint("cache-detach-mid-reclaim")?;

                // Step 5: Reclaim LVs strictly through guard.rs with actual committed layout, tag, and LV UUIDs!
                super::ssd_tier::reclaim_cache_lvs_guarded(
                    id,
                    &home_id,
                    &ca.lv_tag,
                    &ca.cache_members,
                    &ca.cache_lv_uuids,
                    &next,
                )?;
                // Verify bare-origin mount/withdrawal and parity admission/geometry before clearing detach job, authority, and ledger charge.
                let bare_mount_ro: Option<bool> =
                    if let Some(ps) = next.parity_sets.iter().find(|p| p.home_id == home_id) {
                        if (ps.state == super::records::ParitySetState::Ready
                            || ps.state == super::records::ParitySetState::Frozen)
                            && !next.home_given_up(&ps.fs_uuid)
                            && s.check_parity_admitted(id, &home_id).is_ok()
                        {
                            super::parity::session::activate(
                                &s.journal,
                                id,
                                ps,
                                &next.members,
                                true,
                                false,
                            )?
                            .map(|ro| {
                                ro || next.writer_epoch_for(&ps.fs_uuid).is_some()
                                    || next.home_closed(&ps.fs_uuid)
                            })
                        } else {
                            None
                        }
                    } else {
                        let area = next.areas.iter().find(|a| {
                            a.fs_uuid.replace('-', "") == home_id || a.fs_uuid == home_id
                        });
                        Some(area.is_none_or(|area| {
                            next.writer_epoch_for(&area.fs_uuid).is_some()
                                || next.home_closed(&area.fs_uuid)
                                || super::activation::probe(id, &next, area)
                                    .map_or(true, |v| !v.status.writable)
                        }))
                    };
                let suspect =
                    super::damage::file_system_errors(&s.journal, id)?.contains(&origin_uuid);
                if let Some(bare_ro) = bare_mount_ro.map(|ro| ro || suspect) {
                    super::parity::session::mount_origin(
                        &s.journal,
                        id,
                        &next,
                        &home_id,
                        bare_ro,
                        || {
                            super::ssd_tier::mount_bare_origin(
                                id,
                                &origin_dev,
                                ca.origin_sectors,
                                &mount_dir,
                                bare_ro,
                            )
                        },
                    )?;
                } else {
                    super::ssd_tier::withdraw_mount_if_present(id, &mount_dir)?;
                }
                let auth_path = super::ssd_tier::cache_authority_path(id, &home_id);
                if s.journal.exists(&auth_path).unwrap_or(false) {
                    let _ = s
                        .journal
                        .replace(&auth_path, &None::<super::ssd_tier::CacheMirrorAuthority>);
                }
                s.journal
                    .replace(&cdjob_path, &None::<super::ssd_tier::CacheDetachJob>)?;
                if let Ok(mut l) = s.admission_ledger() {
                    l.cache_attachments.remove(&format!("{id}:{home_id}:cache"));
                    s.save_admission_ledger(&l)?;
                }
                super::store::set_cached_pool_pending_job(
                    id,
                    s.has_active_job(id).unwrap_or(false),
                );
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "detached": true,
                    "generation": r.generation,
                }));
            }
            "smart-parity-folder-create" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                require(
                    !s.admission_ledger()?
                        .parity_quarantined_pools
                        .contains_key(id),
                    "pool parity sets are quarantined by admission fence; refusing parity folder creation",
                )?;
                let fname = params["name"]
                    .as_str()
                    .filter(|v| crate::storage::valid_name(v))
                    .ok_or_else(|| invalid("invalid folder name"))?
                    .to_owned();
                let raw_members: Vec<String> =
                    serde_json::from_value(params["members"].clone()).map_err(invalid)?;
                let selected = super::policy::validate_raw_members(&raw_members)?;
                let matching = layout
                    .parity_sets
                    .iter()
                    .rev()
                    .find(|ps| {
                        params["useAvailable"] != true
                            && ps.state == super::records::ParitySetState::Ready
                            && !layout.home_given_up(&ps.fs_uuid)
                            && ps
                                .members
                                .iter()
                                .map(|pm| pm.member_guid.clone())
                                .collect::<BTreeSet<_>>()
                                == selected
                    })
                    .cloned();

                if let Some(ps) = matching {
                    // Path A: attach a new subvolume folder to an existing Ready parity set.
                    let folder_id = self.folder_id()?;
                    let dir = super::parity::mount_path(id, &ps.home_id);
                    super::parity::session::writable(&s.journal, id, &ps)?;
                    // Persist ParityAttachJob before creating the subvolume.
                    let pajob_path = format!("pools/{id}/parity-attach-job");
                    let mut pajob = super::parity::ParityAttachJob {
                        pool: id.to_owned(),
                        home_id: ps.home_id.clone(),
                        fs_uuid: ps.fs_uuid.clone(),
                        folder_id: folder_id.clone(),
                        folder_name: fname.clone(),
                        subvolume_id: None,
                        subvolume_uuid: None,
                        phase: super::parity::ParityAttachPhase::Creating,
                    };
                    s.journal.replace(&pajob_path, &Some(&pajob))?;
                    pending_guard.arm(id);
                    let subvol_path = format!("{dir}/f{folder_id}");
                    let subvol_res: Result<(u64, String)> = (|| {
                        super::linux::command("btrfs", &["subvolume", "create", &subvol_path])?;
                        super::linux::command("btrfs", &["filesystem", "sync", &dir])?;
                        let ident = super::folders::identity(&subvol_path)?
                            .ok_or_else(|| invalid("unreadable parity folder subvolume"))?;
                        pajob.subvolume_id = Some(ident.0);
                        pajob.subvolume_uuid = Some(ident.1.clone());
                        pajob.phase = super::parity::ParityAttachPhase::Committing;
                        s.journal.replace(&pajob_path, &Some(&pajob))?;
                        pending_guard.arm(id);
                        super::failpoint("parity-folder-before-commit")?;
                        Ok(ident)
                    })();
                    let (subvolume_id, subvolume_uuid) = match subvol_res {
                        Ok(ident) => ident,
                        Err(e) => {
                            if super::parity::teardown_aborted_parity_attach(
                                &s.journal, id, &pajob, &layout,
                            )
                            .is_ok()
                            {
                                let _ = s
                                    .journal
                                    .replace(&pajob_path, &None::<super::parity::ParityAttachJob>);
                            }
                            super::store::set_cached_pool_pending_job(
                                id,
                                s.has_active_job(id).unwrap_or(true),
                            );
                            return Err(e);
                        }
                    };
                    let folder = super::records::Folder {
                        id: folder_id.clone(),
                        name: fname.clone(),
                        area: ps.fs_uuid.clone(),
                        subvolume_id,
                        subvolume_uuid,
                        retained_until: None,
                        retained_from: None,
                        previous_versions: None,
                        snapshots: Vec::new(),
                        grants: Vec::new(),
                    };
                    let mut next = layout.clone();
                    next.folders.push(folder.clone());
                    super::policy::check_record_budget(&next, true)?;
                    let disks = next
                        .members
                        .iter()
                        .cloned()
                        .map(RecordDisk::open)
                        .collect::<Result<Vec<_>>>()?;
                    let r = match s.commit(
                        id,
                        Some(&base),
                        enzimos_server_protocol::SmartOperation::SmartFolderCreate,
                        &digest,
                        &next,
                        &disks,
                    ) {
                        Ok(r) => r,
                        Err(e) => {
                            // Resolve decided layout first: roll forward if decided, retain if ambiguous, delete only if uncommitted.
                            if let Ok(decided) = s.verified_layout(id) {
                                if decided.folders.iter().any(|f| f.id == folder.id) {
                                    tracing::warn!(
                                        pool = id,
                                        folder = %folder.id,
                                        %e,
                                        "Path A commit returned error after Decide; rolling forward committed folder"
                                    );
                                    let _ = s.journal.replace(
                                        &pajob_path,
                                        &None::<super::parity::ParityAttachJob>,
                                    );
                                    super::store::set_cached_pool_pending_job(
                                        id,
                                        s.has_active_job(id).unwrap_or(true),
                                    );
                                    let generation = s
                                        .history(id)
                                        .ok()
                                        .and_then(|h| h.tip().map(|t| t.generation))
                                        .unwrap_or(base.generation + 1);
                                    return Ok(json!({
                                        "pool": id,
                                        "folder": folder.id,
                                        "name": folder.name,
                                        "homeId": ps.home_id,
                                        "area": ps.fs_uuid,
                                        "members": selected,
                                        "createdNewSet": false,
                                        "generation": generation,
                                    }));
                                }
                                if super::parity::teardown_aborted_parity_attach(
                                    &s.journal, id, &pajob, &decided,
                                )
                                .is_ok()
                                {
                                    let _ = s.journal.replace(
                                        &pajob_path,
                                        &None::<super::parity::ParityAttachJob>,
                                    );
                                }
                            }
                            super::store::set_cached_pool_pending_job(
                                id,
                                s.has_active_job(id).unwrap_or(true),
                            );
                            return Err(e);
                        }
                    };
                    drop(disks);
                    s.advance_live(&base)?;
                    super::failpoint("parity-folder-after-commit")?;
                    s.journal
                        .replace(&pajob_path, &None::<super::parity::ParityAttachJob>)?;
                    super::store::set_cached_pool_pending_job(
                        id,
                        s.has_active_job(id).unwrap_or(true),
                    );
                    return Ok(json!({
                        "pool": id,
                        "folder": folder.id,
                        "name": folder.name,
                        "homeId": ps.home_id,
                        "area": ps.fs_uuid,
                        "members": selected,
                        "createdNewSet": false,
                        "generation": r.generation,
                    }));
                }

                // Path B: create a new parity set + the named folder atomically in ONE commit.
                let member_bytes = plan["automaticMemberBytes"]
                    .as_u64()
                    .or_else(|| params["memberBytes"].as_u64())
                    .ok_or_else(|| invalid("missing memberBytes"))?;
                drop(priority);
                let made = super::create::start(
                    &mut s,
                    &self.mount,
                    id,
                    super::create::New {
                        members: selected.iter().cloned().collect(),
                        member_bytes,
                        journal_mib: parse_journal_mib(params)?,
                        folder: Some(super::parity::NewFolder {
                            name: fname,
                            id: self.folder_id()?,
                        }),
                    },
                    &digest,
                    &mut pending_guard,
                )?;
                let folder = made
                    .folder
                    .ok_or_else(|| invalid("missing new parity folder"))?;
                return Ok(json!({
                    "pool": id,
                    "folder": folder.id,
                    "name": folder.name,
                    "homeId": made.set.home_id,
                    "area": made.set.fs_uuid,
                    "mdUuid": made.set.md_uuid,
                    "members": selected,
                    "createdNewSet": true,
                    "generation": made.revision.generation,
                }));
            }
            "smart-parity-expand" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let params = plan.get("growth").unwrap_or(params);
                s.check_pool_admitted(id)?;
                let home_id = params["homeId"]
                    .as_str()
                    .filter(|v| super::policy::valid_home_id(v))
                    .ok_or_else(|| invalid("missing or invalid homeId"))?
                    .to_owned();
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .cloned()
                    .ok_or_else(|| invalid("unknown parity set"))?;
                require(
                    ps.supports_spanning(),
                    "Spanning is supported for single-parity (1-disk) sets only; double-parity sets keep uniform 2-disk protection",
                )?;
                require(
                    ps.state == super::records::ParitySetState::Ready,
                    "parity set must be Ready before expanding",
                )?;
                require(
                    !layout
                        .cache_attachments
                        .iter()
                        .any(|c| c.home_id == home_id),
                    "Cannot expand a parity set while an SSD cache is attached; detach the cache first",
                )?;
                require(
                    super::parity::reshape::pending_job(&s.journal, id)?.is_none(),
                    "Cannot expand a parity set while a parity reshape job is active",
                )?;
                let raw_members: Vec<String> =
                    serde_json::from_value(params["members"].clone()).map_err(invalid)?;
                let selected: Vec<String> = super::policy::validate_raw_members(&raw_members)?
                    .into_iter()
                    .collect();
                require(
                    (2..=6).contains(&selected.len()),
                    "spanned tier requires 2 disks (RAID1 mirror) or 3 to 6 disks (RAID5 parity)",
                )?;
                let kind = if selected.len() == 2 {
                    super::records::TierKind::Raid1Mirror
                } else {
                    super::records::TierKind::Raid5Ppl
                };
                let mut available = Vec::with_capacity(selected.len());
                for guid in &selected {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| &m.records_guid == guid)
                        .ok_or_else(|| invalid("unknown pool member for spanned tier"))?;
                    let (_, free) = super::provision::report(id, m)?;
                    let space = super::placement::Space {
                        free_extents: free,
                        ..super::provision::blank_space(m)
                    };
                    available.push(super::placement::available(&space)? * super::placement::EXTENT);
                }
                let req_bytes = params["memberBytes"].as_u64().unwrap_or(0);
                let member_bytes = if req_bytes == 0 {
                    super::parity_capacity::equal_member_bytes(available.iter().copied())
                } else {
                    req_bytes
                };
                require(
                    ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES).contains(&member_bytes)
                        && member_bytes.is_multiple_of(super::placement::EXTENT),
                    "invalid spanned tier member size",
                )?;
                require(
                    available.iter().all(|&a| a >= member_bytes),
                    "not enough free space on one of the selected disks (after recovery reserve)",
                )?;
                super::keep::require_room_for_tier(
                    &super::parity::mount_path(id, &home_id),
                    super::expand::tier_bytes(member_bytes, selected.len()),
                )?;
                let tier_index = ps.next_tier_index();
                let (tier, r) = super::expand::run(
                    &mut s,
                    id,
                    super::expand::Growth {
                        home_id: home_id.clone(),
                        tier_index,
                        kind,
                        members: selected.clone(),
                        member_bytes,
                    },
                    &digest,
                    &mut pending_guard,
                )?;
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "tierIndex": tier_index,
                    "mdUuid": tier.md_uuid,
                    "devid": tier.devid,
                    "members": selected,
                    "generation": r.generation,
                }));
            }
            "smart-parity-evacuate" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                s.check_pool_admitted(id)?;
                let home_id = params["homeId"]
                    .as_str()
                    .filter(|v| super::policy::valid_home_id(v))
                    .ok_or_else(|| invalid("missing or invalid homeId"))?
                    .to_owned();
                let tier_index = params["tierIndex"]
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| invalid("missing tierIndex"))?;
                require(
                    tier_index >= 1,
                    "Tier 0 is the primary tier and cannot be evacuated; only extra tiers (tier >= 1) can be removed",
                )?;
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .cloned()
                    .ok_or_else(|| invalid("unknown parity set"))?;
                let target_tier = ps
                    .extra_tiers
                    .iter()
                    .find(|t| t.tier_index == tier_index)
                    .cloned()
                    .ok_or_else(|| invalid("unknown extra tier on parity set"))?;
                let mount_dir = super::parity::mount_path(id, &home_id);
                // Run ENOSPC preflight BEFORE fencing/retiring SMB shares or persisting the job.
                super::parity::span::check_evacuate_preflight(id, &ps, tier_index, &mount_dir)?;

                let mut base = base;
                let mut layout = layout;
                super::readiness::require_closed(id, &layout, Some(&ps.fs_uuid))?;
                if let Some(c) = super::writers::cohort::Cohort::lookup_home(id, &ps.fs_uuid) {
                    require(
                        if let Some(turn) = priority.as_ref() {
                            c.close_for_maintenance(turn)?
                        } else {
                            c.close_admission()?
                        },
                        "parity writer still executing before tier evacuation",
                    )?;
                    super::readiness::stop_area_folders(id, &ps.fs_uuid)?;
                    super::readiness::detach_area_folders(&layout, &ps.fs_uuid)?;
                    c.retire(&mut s)?;
                    if let Some(tip) = s.history(id)?.tip().cloned() {
                        base = tip;
                    }
                    layout = *s.verified_layout(id)?;
                }
                // Re-check ENOSPC preflight after fencing so no job is persisted if space changed mid-fence.
                super::parity::span::check_evacuate_preflight(id, &ps, tier_index, &mount_dir)?;

                let evjob_path = format!("pools/{id}/parity-evacuate-job");
                let mut evjob = super::parity::ParityEvacuateJob {
                    pool: id.to_owned(),
                    home_id: home_id.clone(),
                    tier_index,
                    md_uuid: target_tier.md_uuid.clone(),
                    devid: target_tier.devid,
                    phase: super::parity::ParityEvacuatePhase::Preflight,
                };
                s.journal.replace(&evjob_path, &Some(&evjob))?;
                pending_guard.arm(id);

                if let Err(e) = super::parity::span::evacuate_extra_tier_from_btrfs(
                    id,
                    &ps,
                    &mut evjob,
                    &mount_dir,
                    |j| s.journal.replace(&evjob_path, &Some(j)),
                ) {
                    if evjob.phase == super::parity::ParityEvacuatePhase::Preflight {
                        let _ = s
                            .journal
                            .replace(&evjob_path, &None::<super::parity::ParityEvacuateJob>);
                        pending_guard.refresh_with(&s);
                    }
                    return Err(e);
                }
                let mut next = layout.clone();
                if let Some(target) = next.parity_sets.iter_mut().find(|p| p.home_id == home_id) {
                    target.extra_tiers.retain(|t| t.tier_index != tier_index);
                }
                let disks = next
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let r = s.commit(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartPoolDiskRemove,
                    &digest,
                    &next,
                    &disks,
                )?;
                if !super::writers::cohort::Cohort::lookup_all(id).is_empty() {
                    super::readiness::advance_writers(&base, &r, &next)?;
                    super::writers::cohort::Cohort::advance_pool_heads(id, &r);
                }
                if let Some(updated) = next.parity_sets.iter().find(|p| p.home_id == home_id) {
                    super::parity::session::sync_tiers(&s.journal, id, updated)?;
                    let mut l = s.admission_ledger()?;
                    let steady_key = format!("{id}:{home_id}:steady");
                    if let Some(entry) = l.mappings.get_mut(&steady_key) {
                        entry.count = updated.total_slice_count();
                    }
                    s.save_admission_ledger(&l)?;
                }
                evjob.phase = super::parity::ParityEvacuatePhase::CleaningUp;
                s.journal.replace(&evjob_path, &Some(&evjob))?;
                let tier_guids: Vec<String> = target_tier
                    .members
                    .iter()
                    .map(|m| m.member_guid.clone())
                    .collect();
                super::parity::span::cleanup_extra_tier_devices(
                    id,
                    &home_id,
                    tier_index,
                    &tier_guids,
                    &next.members,
                )?;
                s.journal
                    .replace(&evjob_path, &None::<super::parity::ParityEvacuateJob>)?;
                pending_guard.refresh_with(&s);
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "tierIndex": tier_index,
                    "generation": r.generation,
                }));
            }
            "smart-parity-set-reshape" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let job = super::parity::reshape::plan(&s, id, &layout, params, digest)?;
                pending_guard.arm(id);
                drop(priority);
                let s = super::parity::reshape::start(s, self.mount.clone(), id, &layout, job)
                    .inspect_err(|_| {
                        if let Err(e) = super::parity::reshape::settle(&self.mount, id) {
                            tracing::warn!(pool = id, %e, "folders stay closed after a parity change");
                        }
                    })?;
                pending_guard.refresh_with(&s);
                return Ok(
                    json!({"pool":id,"homeId":params["homeId"],"revision":s.history(id)?.tip()}),
                );
            }
            "smart-parity-set-scrub" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let home_id = params["homeId"]
                    .as_str()
                    .ok_or_else(|| invalid("missing homeId"))?;
                drop(s);
                drop(priority);
                let mismatch_cnt = super::pool_check::check_parity_set(
                    &self.mount,
                    id,
                    home_id,
                    &digest,
                    super::pool_check::Cause::Asked,
                )?;
                let journal = super::journal::Journal::pin(self.mount.clone(), false)?;
                let damaged = match layout.parity_sets.iter().find(|p| p.home_id == home_id) {
                    Some(set) => super::parity::rebuild::has_named_damage(&journal, id, set)?,
                    None => false,
                };
                return Ok(
                    json!({"pool": id, "homeId": home_id, "mismatchCnt": mismatch_cnt, "scrubClean": !damaged}),
                );
            }
            "smart-pool-calibrate-disks" => {
                // Release Store before disk I/O; require bounded 16 MiB read samples with timeout.
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                for ps in &layout.parity_sets {
                    require(
                        ps.state == super::records::ParitySetState::Ready,
                        "cannot calibrate disks while a parity set is unhealthy, frozen, or initialising",
                    )?;
                    super::parity::session::writable(&s.journal, id, ps)?;
                }
                for m in &layout.members {
                    let vg_name = super::provision::vg(id, m);
                    require(
                        !super::linux::is_probe_stuck(&m.disk.by_id)
                            && !super::linux::is_probe_stuck(&vg_name),
                        "calibration unavailable: a previous probe on a pool disk is still stuck in kernel I/O",
                    )?;
                }
                require(
                    !s.has_active_job(id)?,
                    "cannot calibrate disks while an allocation job is active",
                )?;
                let base_tip = base.clone();
                let members_snap = layout.members.clone();
                let wait_dur = std::time::Duration::from_secs(20);
                // Drop Store + priority BEFORE synchronous block reads so unrelated operations are never blocked.
                drop(s);
                drop(priority);

                let now = crate::storage::now();
                let mut speeds = std::collections::BTreeMap::new();
                let mut extents = std::collections::BTreeMap::new();
                for m in &members_snap {
                    let media = super::preview::detect_media_kind(&m.disk.by_id);
                    let perf = super::preview::calibrate_disk_perf(&m.disk.by_id, media, now)?;
                    speeds.insert(m.records_guid.clone(), perf);
                    let vg_name = super::provision::vg(id, m);
                    let out = super::linux::lvm_timeout(
                        &vg_name,
                        "vgs",
                        &["--noheadings", "-o", "vg_free_count", &vg_name],
                        std::time::Duration::from_secs(5),
                    )?;
                    let cnt = out.trim().parse::<u64>().map_err(|e| {
                        super::unavailable(format!(
                            "failed to parse free extents for VG {vg_name}: {e}"
                        ))
                    })?;
                    extents.insert(m.records_guid.clone(), cnt);
                }

                let st = Store::open_wait(self.mount.clone(), wait_dur)?;
                require(
                    st.history(id)?.tip() == Some(&base_tip),
                    "pool layout changed during calibration; rerun calibration",
                )?;
                let cached_ext = super::store::CachedFreeExtents {
                    revision_digest: base_tip.digest.clone(),
                    generation: base_tip.generation,
                    captured_at: now,
                    extents: extents.clone(),
                };
                st.journal
                    .replace(&format!("pools/{id}/disk-speeds"), &speeds)?;
                st.journal
                    .replace(&format!("pools/{id}/free-extents"), &cached_ext)?;
                super::store::cache_disk_perf(id, speeds.clone());
                super::store::cache_free_extents(
                    id,
                    &base_tip.digest,
                    base_tip.generation,
                    now,
                    extents.clone(),
                );
                return Ok(json!({
                    "pool": id,
                    "calibrated": speeds.len(),
                    "measuredAt": now,
                    "revisionDigest": base_tip.digest,
                    "generation": base_tip.generation,
                    "diskSpeeds": speeds,
                    "freeExtents": extents,
                }));
            }
            "smart-parity-set-maintenance" => {
                // Guided maintenance flow for frozen parity sets.
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let home_id = params["homeId"]
                    .as_str()
                    .ok_or_else(|| invalid("missing homeId"))?
                    .to_owned();
                let action = params["action"]
                    .as_str()
                    .ok_or_else(|| invalid("missing maintenance action"))?;
                let set = layout
                    .parity_sets
                    .iter()
                    .find(|ps| ps.home_id == home_id)
                    .ok_or_else(|| invalid("unknown parity set"))?
                    .clone();
                let ev_path = format!("pools/{id}/parity-maintenance-evidence-{home_id}");
                if action == "rebuild-and-verify" && super::parity::session::unread(id, &home_id) {
                    // Reading everything takes long, so other work goes on.
                    drop(s);
                    drop(priority.take());
                    super::pool_check::read_newest(&self.mount, id, &layout, &set)?;
                    s = Store::open_wait(self.mount.clone(), std::time::Duration::from_secs(20))?;
                    require(
                        s.verified_layout(id)?.parity_sets.contains(&set),
                        "this storage changed during the check. Check again",
                    )?;
                }
                if action == "evidence" {
                    let mut member_evidence = Vec::new();
                    let mut complete = true;
                    let mut detail_ok = true;
                    let mut md_detail = String::new();
                    let mut probe = |program: &str, args: &[&str]| {
                        super::linux::command(program, args).map_or_else(
                            |e| {
                                complete = false;
                                (false, format!("unavailable: {e}"))
                            },
                            |out| (true, out),
                        )
                    };
                    for (tier, members) in set.groups() {
                        for pm in members {
                            let name = super::parity::span::tier_dm_name(
                                id,
                                &pm.member_guid,
                                &home_id,
                                tier,
                            );
                            let mapper = format!("/dev/mapper/{name}");
                            let (dm_ok, dm_status) = probe("dmsetup", &["status", &name]);
                            let (md_ok, md_exam) = probe("mdadm", &["--examine", &mapper]);
                            member_evidence.push(json!({
                                "memberGuid": pm.member_guid,
                                "dmName": name,
                                "dmStatusAvailable": dm_ok,
                                "dmStatus": dm_status.trim(),
                                "mdExamineAvailable": md_ok,
                                "mdExamine": md_exam.trim(),
                            }));
                        }
                        let md_dev = super::parity::span::tier_md_path(id, &home_id, tier);
                        let (ok, detail) = probe("mdadm", &["--detail", &md_dev]);
                        detail_ok &= ok;
                        md_detail.push_str(&detail);
                    }
                    let bundle = json!({
                        "pool": id,
                        "homeId": home_id,
                        "revisionDigest": base.digest,
                        "generation": base.generation,
                        "state": set.state,
                        "capturedAt": crate::storage::now(),
                        "complete": complete,
                        "mdDetailAvailable": detail_ok,
                        "mdDetail": md_detail.trim(),
                        "members": member_evidence,
                    });
                    s.journal.replace(&ev_path, &bundle)?;
                    return Ok(bundle);
                }
                // Writable repair needs evidence for this exact frozen revision and fresh admission and geometry checks.
                require(
                    set.state == super::records::ParitySetState::Frozen,
                    match set.state {
                        super::records::ParitySetState::Ready => {
                            "parity set is already Ready; use smart-parity-set-scrub instead"
                        }
                        super::records::ParitySetState::DirtyDegraded => {
                            "parity set is dirty-degraded and cannot be verified online by sync_action=check; replace the failed disk, or copy the files you need and delete the pool"
                        }
                        _ => "parity set is not Frozen",
                    },
                )?;
                require(
                    s.journal.exists(&ev_path)?,
                    "capture diagnostic evidence first before guided rebuild",
                )?;
                let ev: serde_json::Value = s.journal.single(&ev_path)?;
                require(
                    ev["pool"].as_str() == Some(id)
                        && ev["homeId"].as_str() == Some(home_id.as_str())
                        && ev["revisionDigest"].as_str() == Some(base.digest.as_str()),
                    "diagnostic evidence is stale or belongs to a different revision; recapture evidence first",
                )?;
                s.check_parity_admitted(id, &home_id)?;
                let maint_base = base.clone();
                let cache = layout
                    .cache_attachments
                    .iter()
                    .find(|ca| ca.home_id == home_id);
                super::pool_check::remount_for_check(&mut s, id, &layout, &set)?;
                let journal = super::journal::Journal::pin(self.mount.clone(), false)?;
                let generation = super::parity::session::begin(&journal, id, &set)?;
                let wait_dur = std::time::Duration::from_secs(20);
                let members_snap = layout.members.clone();
                drop(s);
                drop(priority);

                let dir = super::parity::mount_path(id, &home_id);
                let mounted = super::parity::session::inspect(&journal, id, &set, || {
                    if super::linux::mounted(&dir, &set.fs_uuid, 5)? {
                        return require(
                            super::activation::option(&dir, "ro")?,
                            "guided verification requires a read-only mount",
                        );
                    }
                    require(
                        cache.is_none(),
                        "recover the cache stack before guided verification",
                    )?;
                    let mut ro_set = set.clone();
                    ro_set.state = super::records::ParitySetState::Ready;
                    super::parity::assemble_readonly(&journal, id, &ro_set, &members_snap)?;
                    Ok(())
                });
                if let Err(e) = mounted {
                    super::parity::session::fence(&journal, id, &set)?;
                    return Err(e);
                }

                let mut damage_reason: Option<String> = None;
                let mut incomplete_reason: Option<String> = None;
                let mut scrubbed = None;
                let mut checked = super::parity::session::check(&journal, id, &set, cache, false);
                if let Ok(proof) = &checked
                    && proof.mismatch_cnt > 0
                    && !proof.degraded_during_check
                {
                    use super::parity::rebuild::match_parity;
                    match match_parity(&journal, id, &layout, &set, cache) {
                        Ok(Some((proof, status))) => {
                            scrubbed = Some(status);
                            checked = Ok(proof);
                        }
                        Ok(None) => {}
                        Err(e) => checked = Err(e),
                    }
                }
                match checked {
                    Ok(proof) => {
                        if proof.mismatch_cnt > 0 {
                            damage_reason = Some(format!(
                                "The check found {} sectors that don't match. You can open the files, but this folder can't be saved to for now. Keep a copy of them in another place. You don't have to delete the pool.",
                                proof.mismatch_cnt
                            ));
                        } else if proof.degraded_during_check {
                            damage_reason =
                                Some("md array became degraded during guided verification".into());
                        } else if let Err(e) = super::parity::verify_scrub_completion(&proof) {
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
                        super::parity::session::fence(&journal, id, &set)?;
                        return Err(e);
                    }
                }
                if damage_reason.is_none() && incomplete_reason.is_none() {
                    use super::parity::rebuild;
                    let read = || match scrubbed {
                        Some(status) => Ok(status),
                        None => super::damage::read_closed(&journal, id, &set.fs_uuid, &dir),
                    };
                    match super::parity::check_source(id, &set, cache).and_then(|()| read()) {
                        Ok(status) if super::linux::clean_scrub(&status) => {
                            if let Err(e) = rebuild::forget_damage(&journal, id, &set) {
                                incomplete_reason = Some(e.to_string());
                            }
                        }
                        Ok(status) => {
                            damage_reason =
                                rebuild::name_damage(&journal, id, &layout, &set, &status)
                                    .unwrap_or_else(|e| Some(e.1));
                        }
                        Err(e) => damage_reason = Some(format!("btrfs scrub failed: {e}")),
                    }
                }
                if let Some(reason) = damage_reason {
                    super::parity::session::fence(&journal, id, &set)?;
                    super::pool_check::set_problem(&journal, id, &layout, &set.fs_uuid, &reason)?;
                    return Err(invalid(format!(
                        "guided verification detected damage ({reason}); parity set remains frozen read-only"
                    )));
                }
                if let Some(reason) = incomplete_reason {
                    super::parity::session::fence(&journal, id, &set)?;
                    return Err(invalid(format!(
                        "guided verification incomplete ({reason}); parity set remains frozen read-only"
                    )));
                }

                // Finalize under Store with exact revision/set/admission/source/geometry checks BEFORE rw,
                // and verified withdrawal on any failure.
                let finalize_res: Result<u64> = (|| {
                    let mut st = Store::open_wait(self.mount.clone(), wait_dur)?;
                    st.check_parity_admitted(id, &home_id)?;
                    require(
                        st.history(id)?.tip() == Some(&maint_base),
                        "pool revision changed during guided maintenance; refusing rw return",
                    )?;
                    let cur_layout = st.verified_layout(id)?;
                    let cur_set = cur_layout
                        .parity_sets
                        .iter()
                        .find(|ps| {
                            ps.home_id == home_id
                                && ps.state == super::records::ParitySetState::Frozen
                        })
                        .ok_or_else(|| {
                            invalid("parity set no longer Frozen during guided finalization")
                        })?;
                    require(
                        cur_set == &set,
                        "parity set definition changed during guided maintenance; refusing rw return",
                    )?;
                    st.check_loss(id)?;
                    super::parity::session::finish(&journal, id, &set, generation, cache, || {
                        super::parity::restore(id, &set)?;
                        let mut next = (*cur_layout).clone();
                        if let Some(ps) =
                            next.parity_sets.iter_mut().find(|ps| ps.home_id == home_id)
                        {
                            ps.state = super::records::ParitySetState::Ready;
                        }
                        let disks = next
                            .members
                            .iter()
                            .cloned()
                            .map(RecordDisk::open)
                            .collect::<Result<Vec<_>>>()?;
                        let r = st.commit(
                            id,
                            Some(&maint_base),
                            enzimos_server_protocol::SmartOperation::SmartPoolScrub,
                            &digest,
                            &next,
                            &disks,
                        )?;
                        drop(disks);
                        if let Err(e) = st.advance_live(&maint_base) {
                            tracing::warn!(pool = id, %e, "open folders not moved to the new revision");
                        }
                        Ok(r.generation)
                    })
                })();
                let generation = match finalize_res {
                    Ok(g) => g,
                    Err(e) => {
                        super::parity::session::fence(&journal, id, &set)?;
                        return Err(e);
                    }
                };
                Store::open_wait(self.mount.clone(), wait_dur)?.after_repair(id)?;
                return Ok(json!({
                    "pool": id,
                    "homeId": home_id,
                    "state": "ready",
                    "writable": true,
                    "generation": generation,
                }));
            }
            "smart-folder-device-change" => {
                let _lease = super::acquire_pool_lease(id, self.kind)?;
                let area_id = if let Some(fid) = params["folder"].as_str() {
                    layout
                        .folders
                        .iter()
                        .find(|f| f.id == fid && f.retained_until.is_none())
                        .ok_or_else(|| invalid("unknown live folder"))?
                        .area
                        .clone()
                } else {
                    params["area"]
                        .as_str()
                        .ok_or_else(|| invalid("missing folder or area"))?
                        .to_owned()
                };
                let area = layout
                    .areas
                    .iter()
                    .find(|a| a.fs_uuid == area_id)
                    .ok_or_else(|| invalid("unknown area"))?
                    .clone();
                super::live_change::uncached(&layout, &area_id)?;
                // Check all folders (live and retained siblings) and require sole live owner.
                let all_folders: Vec<super::Folder> = layout
                    .folders
                    .iter()
                    .filter(|f| f.area == area_id)
                    .cloned()
                    .collect();
                let live_folders: Vec<&super::Folder> = all_folders
                    .iter()
                    .filter(|f| f.retained_until.is_none())
                    .collect();
                require(
                    all_folders.len() == 1 && live_folders.len() == 1,
                    "native device change requires a single live folder with no live or retained siblings on this area — use live cutover or offline conversion",
                )?;
                let exclusive_folder_id = live_folders[0].id.clone();
                let raw_target: Vec<String> =
                    serde_json::from_value(params["members"].clone()).map_err(invalid)?;
                let target_members = super::policy::validate_raw_members(&raw_target)?;
                // Refuse reusing any disk with a pending LV reclaim for this area.
                let reclaim_path = format!("pools/{id}/reclaim-ledger");
                if s.journal.exists(&reclaim_path)? {
                    let reclaim: super::live_change::ReclaimLedger =
                        s.journal.single(&reclaim_path)?;
                    let lv_name = format!("a{area_id}");
                    require(
                        !reclaim
                            .entries
                            .iter()
                            .any(|e| e.lv_name == lv_name && target_members.contains(&e.disk_guid)),
                        "cannot attach or reuse a disk while LV reclaim is still pending for this area",
                    )?;
                }
                let current_members: BTreeSet<String> = area.legs.iter().cloned().collect();
                let current_policy = area.policy.clone().unwrap_or_else(|| {
                    super::policy::LayoutPolicy::from_stage_a_area(area.preset, area.legs.len())
                });
                let target_recipe = if let Some(tc) = params.get("targetCopies") {
                    let n = tc
                        .as_u64()
                        .filter(|&v| v == 2 || v == 3)
                        .ok_or_else(|| invalid("targetCopies must be 2 or 3"))?;
                    super::policy::Recipe::Copies { n: n as u8 }
                } else {
                    super::live_change::spread(&current_policy.recipe, target_members.len())
                };
                let target_policy = super::policy::LayoutPolicy {
                    recipe: target_recipe,
                    scope: super::policy::DiskScope::Exact {
                        members: target_members.clone(),
                    },
                    ..current_policy.clone()
                };
                require(
                    !area.striped(),
                    "Move the folder to another area to use different disks.",
                )?;
                let dev_plan = super::live_change::plan_native_device_change(
                    &area_id,
                    &current_policy,
                    &current_members,
                    &target_policy,
                    &target_members,
                )?;
                // Retire active writer cohort before charging a dedicated-home slot so a busy refusal does not leak it.
                if dev_plan.invalidate_writer_epoch {
                    let open = super::writers::cohort::Cohort::lookup_all(id);
                    if let Some(c) = open.iter().find(|c| c.area == area_id) {
                        require(c.close_admission()?, "writer still executing")?;
                    }
                    if let Some(c) = open.iter().find(|c| c.area == area_id) {
                        // Samba drains while its workers may still wait for Store.
                        // Nothing may share the folder again in between.
                        let _changing = super::access::Changing::begin(id)?;
                        drop(s);
                        drop(priority);
                        if open.len() > 1 {
                            // People go on saving in the other folders.
                            super::readiness::stop_area_folders(id, &area_id)?;
                            s = self.take_again()?.0;
                            c.retire(&mut s)?;
                        } else {
                            super::readiness::stop_pool(id)?;
                            s = self.take_again()?.0;
                            super::writers::cohort::Cohort::retire_all(id, &mut s)?;
                        }
                        priority = None;
                    }
                }
                // Promote sole-resident Auto home to dedicated home after writer admission closes (including live rescue RAM).
                if area.exclusive_folder.is_none() {
                    let mut ledger = s.admission_ledger()?;
                    ledger.admit_dedicated_home_with_live_rescue(
                        super::ledger::DedicatedHomeEntry {
                            pool: id.to_owned(),
                            home_id: area_id.clone(),
                            folder_id: exclusive_folder_id.clone(),
                        },
                    )?;
                    s.save_admission_ledger(&ledger)?;
                }
                // Refresh head/layout if writer retirement advanced generation.
                let base = s
                    .history(id)?
                    .tip()
                    .cloned()
                    .ok_or_else(|| invalid("missing head"))?;
                let layout = *s.verified_layout(id)?;

                super::disk_move::check(
                    id,
                    &layout,
                    &area,
                    &dev_plan.add_members,
                    dev_plan.target_data_profile.starts_with("raid1"),
                )?;

                // Persist durable DeviceChangeJob (Prepared) before calling lvcreate.
                let djob_path = format!("pools/{id}/device-change-job");
                let mut removed_entries = Vec::new();
                for guid in &dev_plan.remove_members {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| m.records_guid == *guid)
                        .ok_or_else(|| invalid("missing removed member"))?;
                    let vg_name = super::provision::vg(id, m);
                    let lv_name = format!("a{area_id}");
                    let lv_uuid = super::live_change::lv_uuid_of(&vg_name, &lv_name)?;
                    removed_entries.push(super::live_change::ReclaimEntry {
                        disk_guid: guid.clone(),
                        vg_name,
                        lv_name,
                        lv_uuid,
                    });
                }
                let job_id = super::nonce()?;
                let job_tag = super::live_change::lv_tag_for_job(&job_id);
                let mut djob = super::live_change::DeviceChangeJob {
                    job_id,
                    base_txid: base.txid.clone(),
                    base_digest: base.digest.clone(),
                    pool: id.to_owned(),
                    folder_id: exclusive_folder_id,
                    area_uuid: area_id.clone(),
                    target_policy,
                    target_members: target_members.iter().cloned().collect(),
                    added_lvs: Vec::new(),
                    removed_lvs: removed_entries,
                    phase: super::live_change::DeviceChangePhase::Prepared,
                    decision_txid: None,
                    boundary: None,
                    undo: false,
                    problem: None,
                    returned: vec![],
                    lost: Vec::new(),
                };
                // Mark pending job & invalidate cached free extents right as the durable job is written.
                pending_guard.arm(id);
                s.journal.replace(&djob_path, &Some(&djob))?;

                // Tag LVs with `enz_dc_{job_id}` through `mutate_pv` so a crash before updating `added_lvs` keeps the allocation record.
                let leg_bytes = area
                    .devices
                    .values()
                    .map(|d| d.bytes)
                    .min()
                    .ok_or_else(|| invalid("missing existing leg size"))?;
                for guid in &dev_plan.add_members {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| m.records_guid == *guid)
                        .ok_or_else(|| invalid("missing target member"))?;
                    let vg_name = super::provision::vg(id, m);
                    let lv_name = format!("a{area_id}");
                    let lv_path = format!("/dev/{vg_name}/{lv_name}");
                    require(
                        !std::path::Path::new(&lv_path)
                            .try_exists()
                            .map_err(super::unavailable)?,
                        "unexpected preexisting LV on target disk; clean up before adding",
                    )?;
                    let sz = format!("{leg_bytes}b");
                    super::linux::mutate_pv(
                        m,
                        "lvcreate",
                        &[
                            "-y", "-W", "y", "-Z", "n", "--addtag", "enz_lv", "--addtag", &job_tag,
                            "-L", &sz, "-n", &lv_name, &vg_name,
                        ],
                    )?;
                    super::failpoint("device-change-after-lvcreate")?;
                    let lv_uuid = super::live_change::lv_uuid_of(&vg_name, &lv_name)?;
                    djob.added_lvs.push(super::live_change::ReclaimEntry {
                        disk_guid: guid.clone(),
                        vg_name,
                        lv_name,
                        lv_uuid,
                    });
                    // Mark pending job & invalidate cached free extents right as the durable job is written.
                    pending_guard.arm(id);
                    s.journal.replace(&djob_path, &Some(&djob))?;
                }
                djob.phase = super::live_change::DeviceChangePhase::Mutating;
                // Mark pending job & invalidate cached free extents right as the durable job is written.
                pending_guard.arm(id);
                s.journal.replace(&djob_path, &Some(&djob))?;

                // Drop Store lock while the files move, holding `_lease`.
                drop(s);
                drop(priority);
                super::disk_move::finish(&self.mount, id)?;
                let s = Store::open_wait(self.mount.clone(), std::time::Duration::from_secs(20))?;
                pending_guard.refresh_with(&s);
                return Ok(json!({
                    "pool": id,
                    "area": area_id,
                    "legs": target_members,
                    "generation": s.history(id)?.tip().map(|r| r.generation),
                }));
            }
            kind if kind.starts_with("smart-folder-") => {
                let (op, steps) = super::folders::steps(
                    kind,
                    &layout,
                    params,
                    crate::storage::now(),
                    self.stage_id.clone(),
                )?;
                let answer = match steps.first() {
                    Some(super::jobs::Step::CreateFolder { folder, .. }) if self.restoring => {
                        json!({"pool":id,"folder":folder})
                    }
                    Some(super::jobs::Step::Snapshot { target, .. }) => {
                        json!({"pool":id,"snapshot":target})
                    }
                    _ => json!({"pool":id}),
                };
                let job = s.begin_job(&base, &layout, op, &digest, steps)?;
                if super::folders::additive(&job)
                    && (super::pool_checking(id)
                        || !super::writers::cohort::Cohort::lookup_all(id).is_empty())
                {
                    s.drive_live_folder(&job)?;
                    s.advance_live(&base)?;
                    return Ok(answer);
                }
                if super::folders::additive(&job) {
                    let done = s.resume_linux(id);
                    s.settle_additive(&job, done)?;
                    s.advance_live(&base)?;
                    return Ok(answer);
                }
            }
            _ => return Err(invalid("unsupported Smart operation")),
        }
        s.resume_linux(id)?;
        Ok(json!({"pool":id}))
    }
}

/// A checksum fault can retire the folder's writers while the owner starts
/// the check. Keep the fresh review and ignore only writer and revision churn.
fn same_scrub(reviewed: &Value, current: &Value) -> bool {
    fn subject(plan: &Value) -> Option<Value> {
        let mut plan = plan.clone();
        let layout = plan["layout"].as_object_mut()?;
        layout.remove("writers_active");
        layout.remove("active_writer_homes");
        let revision = plan["revision"].as_object_mut()?;
        for key in ["generation", "writer_epoch", "txid", "parent", "digest"] {
            revision.remove(key);
        }
        Some(plan)
    }
    subject(reviewed).is_some_and(|s| subject(current) == Some(s))
}

/// Saving starts again once the cache is off, which records new writer epochs.
/// Everything else has to be as reviewed.
fn same_without_cache(reviewed: &Value, current: &Value, home: &str) -> bool {
    let layout = |plan: &Value| -> Option<super::Layout> {
        let mut layout: super::Layout = serde_json::from_value(plan["layout"].clone()).ok()?;
        layout.writers_active = None;
        layout.active_writer_homes.clear();
        Some(layout)
    };
    let expected = layout(reviewed).map(|mut l| {
        l.cache_attachments.retain(|c| c.home_id != home);
        json!(l)
    });
    expected.is_some()
        && expected == layout(current).map(|l| json!(l))
        && reviewed["steps"] == current["steps"]
}

#[test]
fn replacing_after_the_cache_is_off_ignores_only_new_writers() {
    let mut before = json!({
        "layout":{"name":"Pool","members":[],"retired":[],"areas":[],"folders":[]},
        "steps":[],
    });
    let mut after = before.clone();
    before["layout"]["writers_active"] = json!(["old", "home"]);
    after["layout"]["writers_active"] = json!(["new", "home"]);
    after["layout"]["active_writer_homes"] = json!({"home":"new"});
    assert!(same_without_cache(&before, &after, "home"));
    after["layout"]["name"] = json!("Other");
    assert!(!same_without_cache(&before, &after, "home"));
}

#[test]
fn checking_after_a_writer_stops_still_requires_the_same_disks() {
    let mut plan = json!({
        "params":{"pool":"pool","homeId":"home"},
        "layout":{"writers_active":["epoch","home"],"active_writer_homes":{"home":"epoch"},"members":["one","two"]},
        "revision":{"installation":"server","generation":1}
    });
    let before = plan.clone();
    plan["layout"]
        .as_object_mut()
        .unwrap()
        .remove("writers_active");
    plan["layout"]
        .as_object_mut()
        .unwrap()
        .remove("active_writer_homes");
    plan["revision"]["generation"] = json!(2);
    assert!(same_scrub(&before, &plan));
    plan["layout"]["members"][1] = json!("three");
    assert!(!same_scrub(&before, &plan));
}

/// Saving, snapshots and checks move a pool to new revisions all the time. The
/// reviewed change still holds if its own folder and the homes are the same.
fn same_folder(reviewed: &Value, current: &Value) -> bool {
    let subject = |plan: &Value| -> Option<(Value, Vec<String>, Option<super::Folder>)> {
        let layout: super::Layout = serde_json::from_value(plan["layout"].clone()).ok()?;
        let mut folder = layout
            .folders
            .iter()
            .find(|f| plan["params"]["folder"] == f.id)
            .cloned();
        if let Some(f) = &mut folder {
            f.snapshots.clear();
        }
        let homes = layout.areas.into_iter().map(|a| a.fs_uuid).collect();
        Some((plan["operation"].clone(), homes, folder))
    };
    reviewed["replacesWaiting"] == current["replacesWaiting"]
        && reviewed["params"] == current["params"]
        && subject(reviewed).is_some_and(|s| subject(current) == Some(s))
}

/// Whether homes are open that nobody edits and no application uses.
fn homes_idle(pool: &str, layout: &super::Layout) -> bool {
    use super::writers::cohort::Cohort;
    let open = layout.active_writer_home_ids();
    !open.is_empty()
        && open
            .iter()
            .all(|area| Cohort::lookup_home(pool, area).is_some_and(|c| c.idle()))
}

fn without_editors(pool: &str, layout: &super::Layout) -> bool {
    use super::writers::cohort::Cohort;
    (layout.active_writer_home_ids().iter())
        .all(|area| Cohort::lookup_home(pool, area).is_some_and(|c| !c.has_editors()))
}

#[test]
fn the_other_folders_follow_only_when_nothing_but_the_fast_half_changed() {
    let half = |hdd: &str| {
        json!({"homeId":"home","ssdSide":["ssd"],"hddSide":[hdd],"mdUuid":"md",
            "fsUuid":"fs","exportedSectors":8,"degradedWriterEpoch":false})
    };
    let plan = |hdd: &str, name: &str| {
        json!({"steps":[],"layout":{"name":name,"members":[],"retired":[],"areas":[],
            "folders":[],"fast_mirrors":[half(hdd)]}})
    };
    let request = json!({"homeId":"home","side":"hdd","replacementMembers":["new"]});
    let before = plan("old", "Pool");
    assert!(same_beside_half(&before, &plan("new", "Pool"), &request));
    assert!(!same_beside_half(&before, &plan("old", "Pool"), &request));
    assert!(!same_beside_half(&before, &plan("new", "Other"), &request));
}

fn opening_charge() -> super::writers::budget::Charge {
    // Opening a share needs metadata, but has no incoming data yet.
    // The permit broker checks the full watermark before admitting writes.
    super::writers::budget::Charge {
        data: 0,
        metadata: 4 << 20,
        allocate: false,
        deletes: true,
    }
}

/// Editing needs the home open. The first editor of a home opens it.
pub(super) fn open_home(
    s: &mut Store,
    revision: &super::Revision,
    area: &str,
) -> Result<std::sync::Arc<super::writers::cohort::Cohort>> {
    use super::writers::budget::Preparation;
    if let Some(c) = super::writers::cohort::Cohort::lookup_home(&revision.pool, area) {
        return Ok(c);
    }
    let Preparation::Ready(head) =
        s.prepare_writers(revision, area, opening_charge(), 0, &Default::default())?
    else {
        return Err(invalid("insufficient initial writer headroom"));
    };
    s.begin_writers(&head, area)
}

/// The review said whose access the files get, and the owner agreed.
fn replaces(refused: &crate::operation::Refusal, params: &Value) -> bool {
    refused.0 == super::audit::OTHER_PEOPLE && params["replaceAccess"] == true
}

const LOST: &str = "This folder can't be opened any more, because more of its disks are gone than it can do without. You can only take access away.";
const LOST_FOLDER: &str = "This folder can't be opened any more, because more of its disks are gone than it can do without. Its other parts stay on the disks, so it can't be changed or deleted for now.";
const EXTENDS_LATER: &str = "An existing folder of this pool can't be extended onto a new disk for now. Add the disk first.";
const NEEDS_DISK: &str = "This folder is read-only until its missing disk is replaced. Until then you can only take access away.";
/// The people asked for, and what comparing them with the files needs. Many
/// files take long to look through, so Store isn't held meanwhile.
struct People {
    pool: String,
    layout: super::Layout,
    folder: super::Folder,
    users: BTreeMap<String, String>,
    editors: Option<BTreeSet<String>>,
    had: BTreeSet<(String, String)>,
    awaits_check: bool,
}

impl People {
    /// Refuse before anything is withdrawn when existing files don't allow
    /// the requested people.
    fn check(&self) -> Result<()> {
        super::audit::check_people(
            &self.pool,
            &self.layout,
            &self.folder,
            &self.users,
            self.editors.as_ref(),
        )
    }

    /// Reviews giving a folder with files to other people.
    fn replacement(&self) -> Result<Value> {
        require(!self.awaits_check, AWAITS_CHECK)?;
        require(!self.users.is_empty(), "choose people first")?;
        let found = super::audit::entries(&self.pool, &self.layout, &self.folder)?;
        super::audit::check_room(&self.pool, &self.layout, &self.folder, found.files)?;
        let now = self.users.clone().into_iter().collect();
        let names = |all: &BTreeSet<(String, String)>, but: &BTreeSet<(String, String)>| {
            all.difference(but).map(|x| x.1.clone()).collect::<Vec<_>>()
        };
        Ok(json!({
            "files": found.files,
            "deletedAccounts": found.deleted,
            "gains": names(&now, &self.had),
            "loses": names(&self.had, &now),
        }))
    }
}

const AWAITS_CHECK: &str =
    "This folder is read-only until its disk check has passed. Try again after that.";

pub(super) fn awaits_check(s: &Store, pool: &str, layout: &super::Layout, area: &str) -> bool {
    layout.parity_sets.iter().any(|set| {
        set.fs_uuid == area && super::parity::session::unresolved(&s.journal, pool, &set.home_id)
    })
}

impl Store {
    pub(super) fn check_new_name(&self, name: &str) -> Result<()> {
        for id in self.enrolled_pools()? {
            let h = self.history(&id)?;
            if h.destroyed && self.pending_job(&id)?.is_none() {
                continue;
            }
            let plan: Value = self.journal.single(&format!("pools/{id}/provision"))?;
            require(plan["request"]["name"] != name, "pool name in use")?;
        }
        Ok(())
    }
}

impl Provider for Operation {
    fn name(&self) -> &'static str {
        self.kind
    }
    fn plan(&self, params: &Value) -> Result<Value> {
        self.of(params).plan_as(params)
    }
    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let op = self.of(&plan["params"]);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut result = op.perform(&plan, &progress);
                if let Ok(done) = &mut result
                    && plan["params"]["growFolder"].is_string()
                    && let Err(e) = op.grow_onto_new_disk(&plan["params"], &progress)
                {
                    tracing::warn!(%e, "folder not grown onto the new disk");
                    done["folderNotGrown"] = json!(e.to_string());
                }
                // Cache removal and attaching a Parity tier withdraw the shares.
                let reopen = result.as_ref().is_ok_and(|done| {
                    matches!(op.kind, "smart-cache-detach" | "smart-parity-expand")
                        || done["autoGrown"].is_object()
                });
                super::readiness::schedule_refresh(&op.mount, reopen);
                result
            })
            .await
            .map_err(super::unavailable)?
        })
    }
}

/// The change that lets a folder use one more disk of its pool.
fn folder_growth(l: &super::Layout, params: &Value, disk: Option<&str>) -> Result<Value> {
    let folder = l
        .folders
        .iter()
        .find(|f| params["growFolder"] == f.id && f.retained_until.is_none())
        .ok_or_else(|| invalid("unknown live folder"))?;
    let area = l
        .areas
        .iter()
        .find(|a| a.fs_uuid == folder.area)
        .ok_or_else(|| invalid("this folder can't use one more disk by itself"))?;
    require(
        !area.striped(),
        "Move the folder to another area to use different disks.",
    )?;
    let mut members: BTreeSet<&str> = area.legs.iter().map(String::as_str).collect();
    if let Some(disk) = disk {
        let added = l
            .members
            .iter()
            .find(|m| m.disk.id == disk)
            .ok_or_else(|| invalid("the new disk is not in the pool"))?;
        members.insert(&added.records_guid);
    }
    let mut change = json!({"pool": params["pool"], "folder": folder.id, "members": members});
    match area.preset {
        enzimos_server_protocol::SmartPreset::Safe => change["targetCopies"] = json!(2),
        enzimos_server_protocol::SmartPreset::SuperSafe => change["targetCopies"] = json!(3),
        _ => {}
    }
    Ok(change)
}

impl Operation {
    fn grow_onto_new_disk(&self, params: &Value, progress: &ProgressFn) -> Result<()> {
        let layout = {
            let _priority = super::writers::priority::policy(self.kind)?;
            Store::review_policy(self.mount.clone())?.verified_layout(pool(params)?)?
        };
        let change = folder_growth(&layout, params, params["disk"].as_str())?;
        let op = Self::new("smart-folder-device-change", &self.mount, &self.state);
        let plan = op.plan_as(&change)?;
        op.perform(&plan, progress).map(drop)
    }

    /// Giving up what only a cache holds needs the password, like everything
    /// else that `smart-fast-discard` gives up. Apart from that it takes the
    /// same way as turning the cache off.
    fn of(&self, params: &Value) -> Self {
        let mut op = self.clone();
        if op.kind == "smart-fast-discard" && params["homeId"].is_string() {
            op.kind = "smart-cache-discard";
        }
        // A disk that was added again is filled like any other new disk.
        if op.kind == "smart-pool-disk-rejoin" {
            op.kind = "smart-pool-disk-replace";
        }
        op
    }

    fn plan_as(&self, params: &Value) -> Result<Value> {
        let priority = super::writers::priority::policy(self.kind)?;
        let s = if priority.is_some() {
            Store::review_policy(self.mount.clone())?
        } else if self.kind == "smart-pool-disk-replace" {
            use std::time::{Duration, Instant};
            wait_for_replacement(Duration::from_secs(300), None, |end| {
                let store = Store::review_within(
                    self.mount.clone(),
                    end.saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(3)),
                )?;
                replacement_ready(pool(params)?)?;
                Ok(store)
            })?
        } else {
            Store::review(self.mount.clone())?
        };
        if self.kind == "smart-pool-create" {
            let req: Create = serde_json::from_value(params.clone()).map_err(invalid)?;
            s.check_new_name(&req.name)?;
            let mut plan = req.plan(&s, &self.state)?;
            plan["installation"] = json!(s.installation());
            return Ok(plan);
        }
        // Only the schedule marks a snapshot as its own.
        require(
            params.get("automatic").is_none(),
            "unexpected snapshot kind",
        )?;
        let mut plan = self.review(&s, params)?;
        if self.kind == "smart-cache-discard" {
            let layout: super::Layout =
                serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
            let ca = layout
                .cache_attachments
                .iter()
                .find(|c| params["homeId"] == c.home_id)
                .ok_or_else(|| invalid("no SSD cache is attached to this home"))?;
            let (origin, _, dir) =
                super::ssd_tier::resolve_cache_origin(pool(params)?, &ca.home_id, &layout)?;
            // Everything else in the pool goes on while this is read.
            drop(s);
            drop(priority);
            plan["damaged"] = json!(super::ssd_tier::damaged_alone(
                pool(params)?,
                ca,
                &origin,
                &dir,
                &layout
            )?);
            return Ok(plan);
        }
        let mut store = Some((s, priority));
        if self.kind == "smart-folder-share"
            && let Some((s, priority)) = store.take()
        {
            let layout = serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
            let people = Self::requested(&s, pool(params)?, &layout, params)?;
            super::readiness::just_verified(people.users.clone())?;
            drop(s);
            drop(priority);
            if plan["replacesWaiting"].is_null() {
                match people.check() {
                    Err(e) if replaces(&e, params) => {
                        plan["replacement"] = people.replacement()?;
                    }
                    checked => checked?,
                }
            }
        }
        if self.kind == "smart-folder-delete"
            && let Some(folder) = params["folder"].as_str()
        {
            super::readiness::await_files(folder, std::time::Duration::ZERO)?;
        }
        if let Ok(layout) = serde_json::from_value(plan["layout"].clone()) {
            let apps = if self.kind == "smart-pool-disk-replace"
                && let Some(source) = params["member"].as_str()
                && let Some(target) = params["target"].as_str()
                && plan["beside"].is_null()
                && super::parity::rebuild::affected(&layout, source).is_empty()
            {
                let id = pool(params)?;
                let (vms, apps) = super::workloads::on_disk(&self.state, id, &layout, source);
                let minutes = super::topology::estimate(id, &layout, source, target);
                let room = layout
                    .homes()
                    .filter_map(|home| {
                        let names = layout.folder_names(home);
                        if names.is_empty() || layout.home_uses(home, |m| m == source) {
                            return None;
                        }
                        let path = super::writers::home_mount_path(id, &layout, home).ok()?;
                        let open = super::linux::mounted(&path, home, 5).ok()?;
                        let (_, free) = super::telemetry::fs_space(open, &path)?;
                        Some(json!({"names":names,"free":free}))
                    })
                    .collect::<Vec<_>>();
                plan["outage"] = json!({"minutes":minutes, "vms":vms, "room":room});
                apps.into_iter().collect()
            } else if plan["beside"] == true {
                Vec::new()
            } else {
                self.apps(&layout, params, None)
            };
            if !apps.is_empty() {
                plan["apps"] = json!(apps);
            }
            if self.kind == "smart-pool-destroy" {
                plan["stops"] = json!(super::workloads::running_on(&self.state, pool(params)?));
            }
            if self.kind == "smart-pool-adjudicate" {
                // Everything else in the pool goes on while the disks are read.
                drop(store.take());
                plan["caches"] = json!(super::ssd_tier::lost_caches(pool(params)?, &layout));
            }
        }
        Ok(plan)
    }
}

#[test]
fn stopped_status_is_bound_to_the_job_and_distinguishes_replay() {
    for (state, expected) in [
        ("destroyed", "resume"),
        ("fenced", "cancel"),
        ("needsReplay", "inspect"),
        ("needsDecision", "adjudicate"),
    ] {
        let mut v = json!({"pool":"p","revision":{"generation":4},"recordState":state,"decision":{"review":{"keep":["m"]}}});
        if matches!(state, "destroyed" | "fenced") {
            v["job"] = json!({"id":"j","kind":"smart-pool-disk-remove"});
            v["nextAction"] = json!(expected);
        }
        let g = guidance(&v);
        assert_eq!(g["action"], expected);
        assert_eq!(g["revision"], v["revision"]);
        assert_eq!(g["job"], v["job"]["id"]);
        assert_eq!(g["pool"], "p");
        for key in ["reason", "prerequisite", "effect"] {
            assert!(!g[key].as_str().unwrap().is_empty());
        }
    }
}

#[test]
fn a_returned_disk_with_the_only_copy_is_never_offered_for_erasing() {
    let disk = json!({"records_guid":"b","disk":{"model":"HDD","serial":"S2"}});
    let mut v = json!({"recordState":"enrolled","returned":{"b":"different"},"decision":{
        "review":{"keep":["a","b"],"requiresOffline":false},"needed":{"b":["docs"]},
        "expected":[{"expected":{"records_guid":"a"},"state":"current"},{"expected":disk,"state":"current"}],
    }});
    let warning = "Don't erase HDD (S2). It has the only copy of docs.";
    let g = guidance(&v);
    assert_eq!(g["prerequisite"], warning);
    assert!(!g["effect"].as_str().unwrap().contains("can erase"));
    v["decision"]["expected"][0]["state"] = json!("returned");
    assert!(
        guidance(&v)["prerequisite"]
            .as_str()
            .unwrap()
            .ends_with(warning)
    );
    v["decision"]["expected"][0]["state"] = json!("current");
    v["decision"]["expected"][1]["state"] = json!("conflict");
    let g = guidance(&v);
    assert_eq!(g["prerequisite"], warning);
    assert!(g["effect"].as_str().unwrap().contains("disconnect it"));
}

#[test]
fn a_returned_disk_is_only_called_different_after_it_was_compared() {
    let mut v = json!({"recordState":"enrolled","returned":{},"decision":{
        "review":{"keep":["a"],"requiresOffline":false},
        "waiting":{"for":"older","folders":["docs"],"comparing":true},
        "expected":[{"expected":{"records_guid":"a"},"state":"current"},{"expected":{"records_guid":"b"},"state":"returned"}],
    }});
    let g = guidance(&v);
    assert_eq!(g["action"], "changing");
    assert_eq!(g["reason"], "The server is checking the disks of docs.");
    v["decision"]["waiting"]["comparing"] = json!(false);
    let g = guidance(&v);
    assert_eq!(g["action"], "adjudicate");
    assert!(g["reason"].as_str().unwrap().contains("different files"));
}

#[test]
fn preview_requires_a_nonempty_subset_without_repeated_disks() {
    let all = BTreeSet::from(["a".into(), "b".into()]);
    for lost in [vec![], vec!["c".into()], vec!["a".into(), "a".into()]] {
        assert!(survivors(all.clone(), lost).is_err());
    }
    assert_eq!(
        survivors(all.clone(), vec!["a".into()]).unwrap(),
        BTreeSet::from(["b".into()])
    );
    assert!(
        survivors(all, vec!["a".into(), "b".into()])
            .unwrap()
            .is_empty()
    );
}

struct Forecast {
    mount: IntentMount,
    kind: &'static str,
}

fn survivors(mut all: BTreeSet<String>, lost: Vec<String>) -> Result<BTreeSet<String>> {
    require(!lost.is_empty(), "select disks to model")?;
    for id in lost {
        require(all.remove(&id), "unknown or duplicate loss")?;
    }
    Ok(all)
}

impl Query for Forecast {
    fn name(&self) -> &'static str {
        self.kind
    }
    fn run(&self, params: &Value) -> Result<Value> {
        use super::{activation, health, placement, provision};
        use enzimos_server_protocol::SmartPreset::{Fast, Safe, SuperSafe};
        let id = pool(params)?;
        let s = Store::review(self.mount.clone())?;
        let layout = s.verified_layout(id)?;
        let revision = s.history(id)?.tip().cloned();
        if self.kind == "smart-pool-recovery-kit" {
            let folders=layout.folders.iter().map(|f|json!({"id":f.id,"area":f.area,"subvolumeId":f.subvolume_id,"subvolumeUuid":f.subvolume_uuid,"snapshots":f.snapshots,"retainedUntil":f.retained_until,"retainedFrom":f.retained_from})).collect::<Vec<_>>();
            return Ok(
                json!({"schema":1,"revision":revision,"members":layout.members,"areas":layout.areas,"folders":folders,"readOnly":true}),
            );
        }
        if self.kind == "smart-pool-repair-findings" {
            return Ok(json!(super::parity::rebuild::findings(&s.journal, id)?));
        }
        if self.kind == "smart-pool-space" {
            let disks = layout
                .members
                .iter()
                .map(|m| {
                    Ok(placement::Space {
                        member: m.records_guid.clone(),
                        disk_bytes: m.disk.size_bytes,
                        free_extents: provision::report(id, m)?.1,
                        // verified_layout rejects any outstanding job.
                        reserved_extents: 0,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            if let Some(rev) = &revision {
                super::store::cache_free_extents(
                    id,
                    &rev.digest,
                    rev.generation,
                    crate::storage::now(),
                    disks
                        .iter()
                        .map(|d| (d.member.clone(), d.free_extents))
                        .collect(),
                );
            }
            let mut presets = Vec::new();
            for preset in [Safe, SuperSafe, Fast] {
                // LV capacity cannot authorize a filesystem write.
                let estimates = layout
                    .areas
                    .iter()
                    .filter(|a| a.preset == preset)
                    .map(|a| {
                        (
                            a.fs_uuid.clone(),
                            super::growth::estimate(id, &layout, a).ok(),
                        )
                    })
                    .collect::<std::collections::BTreeMap<_, _>>();
                let estimate = (!estimates.is_empty())
                    .then(|| {
                        estimates
                            .values()
                            .try_fold(0u64, |sum, value| sum.checked_add((*value)?))
                    })
                    .flatten();
                let (mut capacity, witness) = placement::capacity(preset, &disks, estimate)?;
                capacity.largest_home_bytes =
                    estimates.values().flatten().copied().max().unwrap_or(0);
                presets.push(
                    json!({"capacity":capacity,"witness":witness,"estimates":estimates,"writableEstimateKnown":estimate.is_some()}),
                );
            }
            let available = disks
                .iter()
                .map(|d| {
                    Ok((
                        d.member.clone(),
                        placement::available(d)? / placement::STEP
                            * placement::STEP
                            * placement::EXTENT,
                    ))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
            use super::preview::{AutoGrowPlan, MediaKind};
            let growth = |media| match plan_growth(&s, id, &layout, false, Some(media)) {
                Ok(AutoGrowPlan::ExpandParity { .. }) => Some("grows"),
                Ok(AutoGrowPlan::UnmatchedTail { .. }) => Some("waits"),
                Ok(AutoGrowPlan::Full { .. }) => Some("full"),
                _ => None,
            };
            let unusable = match plan_growth(&s, id, &layout, false, None) {
                Ok(AutoGrowPlan::Full { usable_gain_bytes }) => usable_gain_bytes,
                _ => 0,
            };
            let (max, used) = s.host_budget()?.places();
            let growth = json!({"hdd":growth(MediaKind::Hdd),"ssd":growth(MediaKind::Ssd)});
            return Ok(
                json!({"revision":revision,"presets":presets,"available":available,"newDiskGrowth":growth,"unusableBytes":unusable,"parityDisks":{"max":max,"used":used}}),
            );
        }
        let scrubbed =
            s.scrub_verified(revision.as_ref().ok_or_else(|| invalid("missing head"))?)?;
        let present = survivors(
            layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect(),
            serde_json::from_value(params["lost"].clone()).map_err(invalid)?,
        )?;
        let mut areas = Vec::new();
        let lost = |m: &str| !present.contains(m);
        for home in layout.homes() {
            let mut missing_pairs = None;
            let mut forecast = if let Some(area) = layout.areas.iter().find(|a| a.fs_uuid == home) {
                let v = activation::probe(id, &layout, area)?;
                if area.striped() {
                    missing_pairs = health::missing_pairs(&layout, area, &v.tree, &present).ok();
                }
                health::assess(area, &v.tree, &v.devices, &present, scrubbed)
            } else {
                let whole = !layout.home_uses(home, lost);
                let readable = layout.home_readable(home, lost);
                enzimos_server_protocol::SmartArea {
                    id: home.to_owned(),
                    preset: Safe,
                    readable,
                    writable: whole || readable && layout.saves_without_disk(home),
                    redundancy: u8::from(whole && scrubbed),
                    salvage: enzimos_server_protocol::Salvage::Unknown,
                }
            };
            if layout.cached_saves_lost(home, lost) {
                forecast.readable = false;
                forecast.writable = false;
            }
            let folders = layout
                .folders
                .iter()
                .filter(|f| f.area == home && f.retained_until.is_none())
                .map(|f| &f.id)
                .collect::<Vec<_>>();
            let mut item = json!({"profileAfterLoss":forecast,"folders":folders});
            if let Some(pairs) = missing_pairs {
                item["missingPairs"] = json!(pairs);
            }
            areas.push(item);
        }
        Ok(
            json!({"revision":revision,"areas":areas,"lost":params["lost"],"scrubVerified":scrubbed}),
        )
    }
}

fn inventory(
    s: &Store,
    id: &str,
    layout: &super::Layout,
    revision: &super::Revision,
) -> Result<Value> {
    inventory_with(s, id, layout, revision, &mut BTreeMap::new())
}

type Trees = BTreeMap<String, (String, BTreeMap<u64, String>)>;

fn inventory_with(
    s: &Store,
    id: &str,
    layout: &super::Layout,
    revision: &super::Revision,
    trees: &mut Trees,
) -> Result<Value> {
    use super::{activation, health, linux, telemetry};
    use enzimos_server_protocol::{Salvage, SmartArea, SmartHealth};
    let mut used_bytes = Some(0u64);
    let mut space_by_area: std::collections::BTreeMap<String, Value> =
        std::collections::BTreeMap::new();
    let scrubbed = s.scrub_verified(revision)?;
    let present = layout
        .members
        .iter()
        .filter(|m| !layout.lost(&m.records_guid))
        .map(|m| m.records_guid.clone())
        .collect();
    let moving = super::disk_move::open_job(s, id)?;
    let device_change = moving
        .as_ref()
        .map(|job| super::disk_move::status(id, layout, job));
    let mut areas = Vec::new();
    let mut missing_pairs = std::collections::BTreeMap::new();
    for a in &layout.areas {
        let mut live_tree = None;
        let mut inspect = || -> Result<SmartArea> {
            if let Some(change) = device_change.as_ref().filter(|c| c["area"] == a.fs_uuid) {
                require(change["open"] == true, "area offline")?;
                return Ok(SmartArea {
                    id: a.fs_uuid.clone(),
                    preset: a.preset,
                    readable: true,
                    writable: false,
                    redundancy: 0,
                    salvage: Salvage::Unknown,
                });
            }
            let root = activation::path(id, &a.fs_uuid);
            require(linux::mounted(&root, &a.fs_uuid, 5)?, "area offline")?;
            let (tree, devices) = match trees.entry(a.fs_uuid.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let v = activation::probe(id, layout, a)?;
                    e.insert((v.tree, v.devices))
                }
            };
            let mut state = health::assess(a, tree, devices, &present, scrubbed);
            if state.readable {
                live_tree = Some(tree.clone());
            }
            let opts = linux::command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", &root])?;
            state.writable &= opts.trim().split(',').any(|o| o == "rw");
            Ok(state)
        };
        let area = inspect().unwrap_or_else(|_| SmartArea {
            id: a.fs_uuid.clone(),
            preset: a.preset,
            readable: false,
            writable: false,
            redundancy: 0,
            salvage: Salvage::Unknown,
        });
        // A missing pair prevents a normal mount. Only name it if the
        // remaining verified devices yield a complete, current chunk tree.
        if a.striped()
            && !area.readable
            && a.legs.iter().filter(|m| layout.lost(m)).count() >= 2
            && !layout.local.outdated.contains(&a.fs_uuid)
            && let Ok(v) = activation::probe(id, layout, a)
            && let Ok(pairs) = health::missing_pairs(layout, a, &v.tree, &present)
            && !pairs.is_empty()
        {
            missing_pairs.insert(a.fs_uuid.clone(), pairs);
        }
        let area_path = activation::path(id, &a.fs_uuid);
        used_bytes = telemetry::add_usage(used_bytes, area.readable, &area_path);
        if let Some((total, free)) = telemetry::fs_space(area.readable, &area_path) {
            let estimate = live_tree
                .as_deref()
                .filter(|_| area.writable)
                .and_then(|tree| super::growth::live_estimate(a, tree, free));
            let free = if a.striped() {
                let live = a.legs.iter().filter(|id| !layout.lost(id)).count();
                live_tree
                    .as_deref()
                    .and_then(|tree| super::growth::striped_free(a, tree, live, free).ok())
                    .unwrap_or(0)
            } else {
                free
            };
            space_by_area.insert(
                a.fs_uuid.clone(),
                json!({"totalBytes": total, "freeBytes": free, "estimateBytes": estimate, "usedBytes": telemetry::add_usage(Some(0), true, &area_path)}),
            );
        }
        areas.push(area);
    }
    // Sample cache faults under the same lock as completion, before reporting
    // whether the corresponding parity home can still accept writes.
    let mut cache_statuses = Vec::new();
    for ca in &layout.cache_attachments {
        let mut sample = || {
            let (_, _, mnt) = super::ssd_tier::resolve_cache_origin(id, &ca.home_id, layout)?;
            let status = super::ssd_tier::probe_cache_status(id, ca, &mnt, layout, &s.journal);
            let healthy = !status.fenced && (!status.degraded || status.one_left);
            cache_statuses.push(status);
            require(healthy, "cache health unavailable during inventory")
        };
        if let Some(ps) = layout
            .parity_sets
            .iter()
            .find(|ps| ps.home_id == ca.home_id)
        {
            if let Err(e) = super::parity::session::inspect(&s.journal, id, ps, sample) {
                tracing::warn!(pool=id,home=%ps.home_id,%e,"parity cache unavailable");
            }
        } else {
            let _ = sample();
        }
    }
    let unplugged: Vec<&str> = layout
        .members
        .iter()
        .filter(|m| crate::storage::silent::gone(&m.disk.by_id) && !super::absence::attached(m))
        .map(|m| m.records_guid.as_str())
        .collect();
    let mut parity_statuses = Vec::new();
    let mut parity_frozen = false;
    let mut parity_offline = false;
    for ps in &layout.parity_sets {
        let dir = super::parity::mount_path(id, &ps.home_id);
        let (is_mounted, is_rw) = super::parity::session::inspect(&s.journal, id, ps, || {
            let mounted = linux::mounted(&dir, &ps.fs_uuid, 5)?;
            require(mounted, "parity mount missing during inventory")?;
            let writable = super::activation::option(&dir, "rw")?;
            Ok((mounted, writable))
        })
        .or_else(|e| {
            if super::parity::pending(&e) {
                Err(e)
            } else {
                Ok(Default::default())
            }
        })?;
        let unresolved_scrub =
            super::activation::parity_unresolved_scrub(&s.journal, id, &ps.home_id);
        let without_disk = layout.home_uses(&ps.fs_uuid, |m| layout.lost(m));
        let next_action = match ps.state {
            super::records::ParitySetState::Ready if is_mounted && without_disk => None,
            super::records::ParitySetState::Frozen => {
                parity_frozen = true;
                Some("inspect-frozen-parity-set")
            }
            super::records::ParitySetState::DirtyDegraded => {
                parity_frozen = true;
                Some("rescue-or-owner-rebuild")
            }
            super::records::ParitySetState::Initialising => {
                parity_offline = true;
                Some("cleanup-incomplete-parity-set")
            }
            super::records::ParitySetState::Ready
                if !is_mounted && super::checksums::waits(id, Some(&ps.home_id)) =>
            {
                None
            }
            super::records::ParitySetState::Ready => {
                if !is_mounted {
                    parity_offline = true;
                    Some("inspect-offline-parity-set")
                } else if unresolved_scrub {
                    parity_frozen = true;
                    Some("complete-parity-scrub")
                } else if !is_rw {
                    parity_frozen = true;
                    Some("inspect-readonly-parity-set")
                } else {
                    None
                }
            }
        };
        let parity_folders: Vec<&str> = layout
            .folders
            .iter()
            .filter(|f| f.area == ps.fs_uuid && f.retained_until.is_none())
            .map(|f| f.name.as_str())
            .collect();
        used_bytes = telemetry::add_usage(used_bytes, is_mounted, &dir);
        if let Some((total, free)) = telemetry::fs_space(is_mounted, &dir) {
            space_by_area.insert(
                ps.fs_uuid.clone(),
                json!({"totalBytes": total, "freeBytes": free, "usedBytes": telemetry::add_usage(Some(0), true, &dir)}),
            );
        }
        let mut status = json!({
            "homeId": ps.home_id,
            "state": ps.state,
            "mounted": is_mounted,
            "unresolvedScrub": unresolved_scrub,
            "paused": super::parity::session::paused(id, &ps.home_id).filter(|_| unresolved_scrub),
            "writable": is_rw && !unresolved_scrub && ps.state == super::records::ParitySetState::Ready,
            "nextAction": next_action,
            "folders": parity_folders,
            "cutOff": super::parity::session::cut_off(id, &ps.home_id),
            "rereading": super::checksums::waits(id, Some(&ps.home_id)),
            "fasterAfterRestart": super::checksums::can_mark(ps) && super::checksums::chosen().is_some(),
        });
        status["heldOpen"] = json!(
            super::parity::session::interrupted(id, &ps.home_id)
                && !layout.home_stored_on(&ps.fs_uuid, |m| layout.lost(m))
                && super::readiness::held_open(id, layout, &ps.fs_uuid).unwrap_or(false)
        );
        status["shortRecovery"] = json!(
            unresolved_scrub
                && is_mounted
                && ps.state == super::records::ParitySetState::Ready
                && !layout.home_degraded(&ps.fs_uuid)
                && status["heldOpen"] == false
                && super::parity::session::short_recovery(id, &ps.home_id)
        );
        let md = telemetry::md_dir(&super::parity::md_device_path(id, &ps.home_id));
        let rebuild = telemetry::sample(md.as_deref(), &ps.md_uuid);
        if let (Some(fields), Value::Object(extra)) = (status.as_object_mut(), json!(rebuild)) {
            fields.extend(extra);
        }
        status["checkEtaSeconds"] = json!(
            (ps.extra_tiers.is_empty() && status["paused"] == "checking")
                .then(|| telemetry::check_eta(md.as_deref()))
                .flatten()
        );
        // md drops a failed disk long before a person records it as lost, and
        // notices an unplugged one only at the next write.
        status["groups"] = ps
            .groups()
            .map(|(tier, members)| {
                let device = super::parity::span::tier_md_path(id, &ps.home_id, tier);
                let md = telemetry::md_dir(&device);
                let absent = members
                    .iter()
                    .filter(|m| {
                        unplugged.contains(&m.member_guid.as_str()) || layout.lost(&m.member_guid)
                    })
                    .count();
                let missing = telemetry::disks_missing(md.as_deref())
                    .or((absent > 0).then_some(absent))
                    .map(|n| n.max(absent));
                json!({"missing": missing, "filling": telemetry::filling(md.as_deref())})
            })
            .collect();
        parity_statuses.push(status);
    }
    let area_missing = layout
        .areas
        .iter()
        .any(|a| a.legs.iter().any(|leg| !present.contains(leg)));
    let parity_missing = layout.parity_sets.iter().any(|ps| {
        layout
            .retired
            .iter()
            .any(|m| ps.has_member(&m.records_guid))
    });
    // Keep area health independent of unrelated parity-set faults (per-home isolation).
    let health = if !areas.is_empty() && !areas.iter().any(|a| a.readable) {
        SmartHealth::Offline
    } else if area_missing
        && areas.iter().any(|a| {
            !a.readable
                && (!layout
                    .areas
                    .iter()
                    .any(|b| b.fs_uuid == a.id && b.striped())
                    || missing_pairs.contains_key(&a.id))
        })
    {
        SmartHealth::PartlyLost
    } else if area_missing {
        SmartHealth::Degraded
    } else if areas
        .iter()
        .any(|a| !a.writable && moving.as_ref().is_none_or(|job| job.area_uuid != a.id))
    {
        SmartHealth::Frozen
    } else {
        SmartHealth::Ok
    };
    let parity_health = if parity_offline {
        SmartHealth::Offline
    } else if parity_missing {
        SmartHealth::Degraded
    } else if parity_frozen {
        SmartHealth::Frozen
    } else {
        SmartHealth::Ok
    };
    let issued = s.issued_filter()?;
    let shares = super::names::of_pool(id);
    let rewriting = s.journal.rewrites(id)?;
    let mut folders = layout
        .folders
        .iter()
        .map(|f| {
            let grants = f
                .grants
                .iter()
                .filter(|g| issued(&f.id, g))
                .collect::<Vec<_>>();
            let published = super::readiness::publication(id, &layout.name, f)
                .ok()
                .filter(|(users, _)| {
                    users
                        .iter()
                        .all(|u| grants.iter().any(|g| &g.name_at_grant == u))
                });
            let can_edit = !layout.home_closed(&f.area)
                && areas.iter().all(|a| a.id != f.area || a.writable)
                && super::readiness::editing_available()
                && super::readiness::accepts_editors(id, layout, &f.area)
                && super::writers::home_eligible(s, id, layout, &f.area);
            let hold = s.editing_hold(
                id,
                layout,
                f,
                published.as_ref().map_or(0, |(_, editors)| editors.len()),
            );
            let share = shares.get(&f.name).filter(|_| f.retained_until.is_none());
            json!({"id":f.id,"name":f.name,"share":share,"area":f.area,"retainedUntil":f.retained_until,
               "retainedFrom":f.retained_from,"full":super::keep::full(&f.area),"snapshots":f.snapshots.len(),"grants":grants,
               "history":f.snapshots.iter().map(|s|json!({"name":s.id,"createdAt":s.created,"automatic":s.automatic})).collect::<Vec<_>>(),
               "previousVersions":f.previous_versions.unwrap_or(true),"recordedGrants":f.grants.len(),"publication":published.as_ref().map(|p| &p.0),
               "editors":published.as_ref().map(|p| &p.1),"canEdit":can_edit,
               "changingAccess":rewriting.contains(&f.id),"editingHold":hold,
               "retired":layout.home_given_up(&f.area),"recovery":super::returned::recovery(s,id,layout,f)})
        })
        .collect::<Vec<_>>();
    s.snapshot_status(id, &mut folders);
    let replacing = s.fast_mirror_replacement(id)?;
    let moves = super::pool_busy(id) || s.fast_mirror_fills(id)?;
    let stopped_sides = super::ssd_tier::stopped_sides(id, &s.journal)?;
    // Inventory must never grant authority to a surviving side.
    let fm_statuses: Vec<super::ssd_tier::FastMirrorRuntimeStatus> = layout
        .fast_mirrors
        .iter()
        .map(|fm| {
            let led = (replacing.as_ref())
                .filter(|job| job.leads() && job.home_id == fm.home_id)
                .map(|job| {
                    (
                        job.with_new_side(fm),
                        super::ssd_tier::other_side(&job.side),
                    )
                });
            let fm = led.as_ref().map_or(fm, |(fm, _)| fm);
            let mut status = super::ssd_tier::probe_fast_mirror_status(id, fm, &layout.members);
            let saves = super::writers::cohort::Cohort::lookup_home(id, &fm.fs_uuid)
                .is_some_and(|c| c.admitting());
            if let Some((_, old)) = &led
                && status.mounted
                && status.rebuild_in_place
                && !saves
            {
                status.refusing = fm.side(old).iter().cloned().collect();
            }
            if status.rebuild_in_place
                && !status.writable
                && led.is_none()
                && super::ssd_tier::held_whole(id, fm, &s.journal)
            {
                status.waits_for_check();
            }
            if let Some(disks) = stopped_sides.get(&fm.home_id)
                && replacing
                    .as_ref()
                    .is_none_or(|job| job.home_id != fm.home_id)
                && status.rebuild_in_place
                && (status.missing_side.as_ref()).is_some_and(|side| fm.side(side) == disks)
            {
                let names = layout.members.iter();
                let names = names.filter(|m| disks.contains(&m.records_guid));
                let names = names.map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial));
                status.needs_other_disk(names.collect());
            } else if let Err(e) = status.names_slow_disk(id, fm, layout, &s.journal) {
                tracing::warn!(pool = id, %e, "record of a slow disk unreadable");
            }
            if let Some(job) = &replacing
                && job.home_id == fm.home_id
                && !job.in_place
                && !job.leads()
                && status.mounted
                && moves
            {
                status.gets_new_disk(id, fm, job, &layout.members);
            }
            status.newer_copy =
                super::ssd_tier::newer_copy(id, &fm.home_id, &layout.members, &s.journal)
                    .unwrap_or_else(|e| {
                        tracing::warn!(pool = id, %e, "record of newer files unreadable");
                        None
                    });
            status.unchecked = super::one_side::unchecked(&s.journal, id, fm).unwrap_or(true);
            status.faster_after_restart = status.writable
                && !status.degraded
                && status.first_pass.is_none()
                && !status.unchecked
                && !status.new_disk
                && status.newer_copy.is_none()
                && layout.local.missing.is_empty()
                && !activation::degraded(layout)
                && super::checksums::can_mark_mirror(fm)
                && super::checksums::chosen().is_some()
                && matches!(super::ready::idle(s, id), Ok(Some(_)));
            status.newer_connected = status
                .newer_copy
                .as_ref()
                .is_some_and(super::returned::is_back);
            status
        })
        .collect();
    for fm in &fm_statuses {
        let fm_path = super::ssd_tier::fast_mirror_mount_path(id, &fm.home_id);
        used_bytes = telemetry::add_usage(used_bytes, fm.mounted, &fm_path);
        if let Some((total, free)) = telemetry::fs_space(fm.mounted, &fm_path) {
            space_by_area.insert(
                fm.fs_uuid.clone(),
                json!({"totalBytes": total, "freeBytes": free, "usedBytes": telemetry::add_usage(Some(0), true, &fm_path)}),
            );
        }
    }
    let fm_health = if fm_statuses.iter().any(|s| !s.mounted && !s.rereading) {
        "offline"
    } else if fm_statuses.iter().any(|s| s.degraded) {
        "degraded"
    } else {
        "ok"
    };
    let cache_health = if cache_statuses.len() != layout.cache_attachments.len()
        || cache_statuses.iter().any(|s| s.fenced)
    {
        "fenced"
    } else if cache_statuses.iter().any(|s| s.bypassed) {
        "bypassed"
    } else if cache_statuses
        .iter()
        .any(|s| s.degraded || s.read_error_ssds.is_some())
    {
        "degraded"
    } else {
        "ok"
    };
    let creating = super::create::pending(s, id)
        .ok()
        .flatten()
        .filter(|job| job.phase != super::parity::ParityCreatePhase::Removing)
        .map(|job| {
            json!({
                "name": job.folder.as_ref().map(|f| &f.name),
                "percent": super::create::percent(&job),
                "canStop": super::create::can_stop(&job),
            })
        });
    let preparing: Vec<_> = layout
        .parity_sets
        .iter()
        .filter_map(|set| {
            let percent = super::ready::percent(&s.journal, id, set)?;
            let live = |f: &&super::records::Folder| f.retained_until.is_none();
            let mut folders = layout.folders.iter().filter(live);
            Some(json!({
                "homeId": set.home_id,
                "name": folders.find(|f| f.area == set.fs_uuid).map(|f| &f.name),
                "percent": percent,
            }))
        })
        .collect();
    let active_expand_job = {
        let ejob_path = format!("pools/{id}/parity-expand-job");
        if s.journal.exists(&ejob_path).unwrap_or(false) {
            s.journal
                .single::<Option<super::parity::ParityExpandJob>>(&ejob_path)
                .ok()
                .flatten()
                // What an interrupted growth has left waits for its removal.
                .filter(|j| {
                    (super::expand::running(id) && !super::expand::creating(id))
                        || !matches!(
                            j.phase,
                            super::parity::ParityExpandPhase::Provisioning
                                | super::parity::ParityExpandPhase::ArrayCreating
                        )
                })
                .map(|j| {
                    let bytes_proved: u64 = j.progress.values().map(|p| p.next_offset).sum();
                    let total_bytes = j.member_bytes.saturating_mul(j.members.len() as u64).max(1);
                    json!({
                        "homeId": j.home_id,
                        "tierIndex": j.tier_index,
                        "kind": j.kind,
                        "phase": j.phase,
                        "bytesProved": bytes_proved,
                        "totalBytes": total_bytes,
                        "percent": super::expand::percent(&j),
                        "waitsFor": super::expand::waits_for(id),
                        "foldersClosed": super::expand::folders_closed(id),
                        "missingMembers": unplugged,
                    })
                })
        } else {
            None
        }
    };
    let exposed: Vec<_> = layout
        .folders
        .iter()
        .filter(|f| {
            f.retained_until.is_none()
                && layout.home_exposed(&f.area)
                && layout.home_readable(&f.area, |m| layout.lost(m))
        })
        .map(|f| &f.name)
        .collect();
    // These keep no log of the writes that a power cut stops half-way, so
    // without a disk to spare it can damage files.
    let unguarded: Vec<_> = layout
        .folders
        .iter()
        .filter(|f| {
            exposed.contains(&&f.name)
                && layout
                    .parity_sets
                    .iter()
                    .any(|p| p.fs_uuid == f.area && p.dual())
        })
        .map(|f| &f.name)
        .collect();
    let disks_missing: Vec<_> = layout
        .members
        .iter()
        .chain(&layout.retired)
        .filter(|m| {
            layout.lost(&m.records_guid)
                && layout
                    .homes()
                    .any(|h| layout.home_uses(h, |g| g == m.records_guid))
        })
        .map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial))
        .collect();
    let released = layout.released();
    let retired: Vec<_> = layout
        .retired
        .iter()
        .filter(|m| !released.contains(&m.records_guid))
        .collect();
    let spares_missing = super::absence::spares_gone(&s.journal, id)?;
    let ledger = s.admission_ledger()?;
    let parity_closed = ledger.parity_quarantined_pools.get(id);
    Ok(
        json!({"name":layout.name,"usedBytes":used_bytes,"spaceByArea":space_by_area,"missingPairs":missing_pairs,"members":layout.members,"retired":retired,"bindings":layout.areas,"paritySets":layout.parity_sets,"activeExpandJob":active_expand_job,"growthRequest":super::expand::status(s, id, layout),"creating":creating,"preparing":preparing,"deviceChange":device_change,"writersActive":layout.has_active_writers(),"fastMirrors":layout.fast_mirrors,"fastMirrorStatus":fm_statuses,"fastMirrorHealth":fm_health,"cacheAttachments":layout.cache_attachments,"cacheStatus":cache_statuses,"cacheHealth":cache_health,"paritySetStatus":parity_statuses,"parityHealth":parity_health,"parityQuarantinedReason":parity_closed,"health":health,"opening":super::writers::opening(id, None),"exposed":exposed,"unguardedSaves":unguarded,"disksBehind":super::absence::held_names(&s.journal, id, layout),"disksMissing":disks_missing,"sparesMissing":spares_missing,"degradedHomes":layout.homes().filter(|h| layout.home_degraded(h)).collect::<Vec<_>>(),"areas":areas,"folders":folders,"scrubVerified":scrubbed}),
    )
}

fn decided_creation(job: &super::parity::ParityCreateJob, layout: &super::Layout) -> bool {
    job.phase == super::parity::ParityCreatePhase::Committing
        && layout.parity_sets.iter().any(|set| {
            set.home_id == job.home_id
                && job.md_uuid.as_ref() == Some(&set.md_uuid)
                && job.fs_uuid.as_ref() == Some(&set.fs_uuid)
        })
}

/// A disk of the pool with what it records. None if that can't be told. A disk
/// that others wait for has only so long to answer.
fn record_of(
    s: &Store,
    h: &super::store::History,
    m: &super::Member,
) -> Result<Option<(RecordDisk, super::assembly::Inspect)>> {
    let looks = s.journal.looks();
    let patience = looks.then(|| s.journal.patience());
    let found = RecordDisk::in_time(m.clone(), patience, false, !looks)
        .and_then(|d| super::assembly::inspect(h, &d).map(|info| (d, info)));
    match found {
        Err(e) if super::parity::pending(&e) => Err(e),
        found => Ok(found.ok()),
    }
}

/// What opens a pool again whose disks are all connected, as long as nothing
/// speaks against any of them: `unlock`, `wait` or `restart`. Also whether that
/// has failed, so that going on without a disk is offered as well.
fn reopens(
    pool: &str,
    layout: &super::records::Layout,
    v: &Value,
    verdicts: &BTreeMap<String, super::absence::Returned>,
    attached: impl Fn(&super::Member) -> bool,
) -> Option<(&'static str, bool)> {
    let decision = &v["decision"];
    let expected = decision["expected"].as_array()?;
    let connected = |m: &Value| m["state"] == "current" || m["state"] == "returned";
    let missing = &layout.local.missing;
    let mut away = layout.members.iter();
    let undecided = expected.iter().all(connected)
        && !missing.is_empty()
        && away.all(|m| !missing.contains(&m.records_guid) || attached(m))
        && verdicts.is_empty()
        && matches!(
            decision["waiting"]["for"].as_str(),
            None | Some("pause" | "return" | "onlyCopy" | "oneSsd" | "cutOff")
        )
        && decision["usableAgain"].is_null()
        && decision["apart"] != true
        && v["stopped"].as_array().is_none_or(Vec::is_empty);
    if !undecided {
        return None;
    }
    let failed = super::writers::failed(&(pool.to_owned(), "returned".to_owned()));
    let next = if v["returned"].as_object().is_some_and(|r| !r.is_empty()) {
        "unlock"
    } else if failed && layout.members.iter().any(super::crypto::is_left_behind) {
        "restart"
    } else {
        "wait"
    };
    Some((next, failed || super::crypto::unlock_failed(pool)))
}

#[test]
fn a_disk_with_a_missing_part_does_not_reopen_the_pool() {
    let (_dir, _store, pool, mut layout, ..) = super::tests::setup();
    let back = layout.members[1].records_guid.clone();
    layout.local.missing.insert(back.clone());
    let v =
        json!({"returned":{},"decision":{"expected":[{"state":"current"},{"state":"returned"}]}});
    let none = BTreeMap::new();
    let whole = reopens(&pool, &layout, &v, &none, |_| true);
    assert_eq!(whole, Some(("wait", false)));
    assert_eq!(
        reopens(&pool, &layout, &v, &none, |m| m.records_guid != back),
        None
    );
}

#[test]
fn a_failed_unlock_or_a_verdict_leaves_the_choice_to_go_on_without_the_disk() {
    use super::absence::Returned;
    let (_dir, _store, pool, mut layout, ..) = super::tests::setup();
    let back = layout.members[1].records_guid.clone();
    layout.local.missing.insert(back.clone());
    let mut v = json!({"decision":{"expected":[{"state":"current"},{"state":"returned"}]}});
    v["returned"][&back] = json!("locked");
    let look = |verdicts| reopens(&pool, &layout, &v, &verdicts, |_| true);
    assert_eq!(look(BTreeMap::new()), Some(("unlock", false)));
    super::crypto::note_unlock(&pool, true);
    assert_eq!(look(BTreeMap::new()), Some(("unlock", true)));
    super::crypto::note_unlock(&pool, false);
    assert_eq!(look(BTreeMap::new()), Some(("unlock", false)));
    assert_eq!(look(BTreeMap::from([(back, Returned::Different)])), None);
}

// Inventory never activates groups or authorizes a decision. Plan and
// Submit both re-read the disks under the mutation lock.
pub(super) fn decision_inventory(s: &Store, id: &str) -> Result<Value> {
    use super::absence::Waits;
    let h = s.history(id)?;
    let head = h.head.as_ref().ok_or_else(|| invalid("missing head"))?;
    require(!h.destroyed, "destroyed")?;
    let unique = super::activation::check_inventory(&head.required)
        .and_then(|_| super::activation::check_inventory(&head.retired))
        .is_ok();
    let live = s.survivable(id, &h)?;
    // All disks stay in while the newest files are copied between them.
    let copy = if live { s.newest_copy(id)? } else { None };
    let only_copy = if live { s.only_copy_behind(id)? } else { None };
    let growth = if live { None } else { s.growth_loss(id)? };
    let set_aside = if let Some((disks, _)) = &only_copy {
        disks.clone()
    } else if live && copy.is_none() && head.required.iter().any(super::absence::attached) {
        s.set_aside(id)?
    } else if let Some(loss) = growth.as_ref().filter(|l| l.reviewed(id) == Some(true)) {
        BTreeSet::from([loss.disk.clone()])
    } else {
        BTreeSet::new()
    };
    let usable = if live && copy.is_none() && set_aside.is_empty() {
        s.usable_again(id)?
    } else {
        None
    };
    let again = if usable.is_some() || live && copy.is_none() && !set_aside.is_empty() {
        s.filled_again(id, &set_aside)?
    } else {
        vec![]
    };
    let stopped_apart = s.stopped_apart(id)?;
    // Before the disks are held open below.
    let waiting = s.waiting(id);
    if let Some(e) = super::news(id, "review", &waiting) {
        tracing::warn!(pool = id, %e, "missing disk not reviewed");
    }
    let waiting = waiting
        .unwrap_or_default()
        .or(only_copy.map(|(_, folders)| Waits::OnlyCopy(folders)))
        .or((!stopped_apart.is_empty()).then_some(Waits::Unclear(stopped_apart)));
    let needed = if live { s.needed(id)? } else { BTreeMap::new() };
    let mut older = BTreeMap::new();
    if let Some((_, layout)) = s.without_missing(id)? {
        for area in layout.homes() {
            let newer = s.unproven(id, &layout, area, &set_aside)?;
            if !newer.is_empty() {
                older.insert(area.to_owned(), json!({"certain":false,"newer":newer}));
            }
        }
    }
    let mut wait_return = false;
    let mut spare = false;
    let mut held = false;
    if let (Some(Waits::Pause), Some((_, layout))) = (&waiting, s.without_missing(id)?) {
        wait_return = s.waits_for_return(id, &layout)?;
        spare = super::absence::missing_spare(&layout).is_some();
        held = layout.homes().any(|home| {
            layout.home_uses(home, |m| set_aside.contains(m))
                && super::readiness::program_holds(id, &layout, home)
        });
    }
    let waiting = waiting.map(|w| match w {
        Waits::Pause if wait_return && spare => json!({"for":"spare"}),
        Waits::Pause if wait_return => json!({"for":"return"}),
        Waits::Pause => json!({"for":"pause","held":held}),
        Waits::OnlyCopy(folders) => json!({"for":"onlyCopy","folders":folders}),
        Waits::Older(folders) => {
            json!({"for":"older","folders":folders,"comparing":s.comparing(id).unwrap_or(false)})
        }
        Waits::Unclear(folders) => json!({"for":"unclear","folders":folders}),
        Waits::OneSsd(folders) => json!({"for":"oneSsd","folders":folders}),
        Waits::CutOff(folders) => json!({"for":"cutOff","folders":folders}),
        Waits::Unfinished => json!({"for":"unfinished"}),
    });
    let waiting = copy.or(waiting);
    let apart = live && s.apart(id)?;
    let mut verified = Vec::new();
    let mut members = Vec::new();
    for m in &head.required {
        let state = if !unique {
            "ambiguous".into()
        } else if crate::storage::silent::gone(&m.disk.by_id) && !super::absence::attached(m) {
            "missing".into()
        } else if set_aside.contains(&m.records_guid) {
            "returned".into()
        } else if let Some((d, info)) = record_of(s, &h, m)? {
            if matches!(info.state, MemberState::Current | MemberState::Prepared)
                && info.current.is_some()
            {
                verified.push(d);
            }
            format!("{:?}", info.state).to_ascii_lowercase()
        } else {
            "conflict".into()
        };
        members.push(json!({"expected":m,"state":state}));
    }
    let keep = verified
        .iter()
        .map(|d| &d.member.records_guid)
        .collect::<Vec<_>>();
    let resolved = s.resolution(id, &verified).ok().map(|(_, l)| l);
    let mut offline = live;
    let mut affected = None;
    let lacks = |ps: &super::records::ParitySet| {
        head.required
            .iter()
            .chain(&head.retired)
            .any(|m| !keep.contains(&&m.records_guid) && ps.has_member(&m.records_guid))
    };
    let moving = resolved
        .as_ref()
        .and_then(|l| super::disk_move::without(s, id, l, &keep).transpose())
        .transpose()?;
    if let Some(l) = &resolved {
        if !live {
            offline = true;
            for a in &l.areas {
                offline &= !super::linux::in_use(&a.fs_uuid)?;
            }
            for m in head
                .required
                .iter()
                .filter(|m| !keep.contains(&&m.records_guid))
            {
                for a in &l.areas {
                    offline &= !Path::new(&super::activation::lv_path(id, m, &a.fs_uuid))
                        .try_exists()
                        .map_err(super::unavailable)?;
                }
            }
        }
        affected = Some(
            l.folders
                .iter()
                .filter(|f| {
                    f.retained_until.is_none()
                        && (l.home_uses(&f.area, |m| !keep.iter().any(|k| *k == m))
                            || moving.as_ref().is_some_and(|(area, _)| *area == f.area))
                })
                .map(|f| &f.name)
                .collect::<Vec<_>>(),
        );
    }
    let kept: Vec<_> = verified.iter().map(|d| d.member.clone()).collect();
    for fm in resolved.iter().flat_map(|l| &l.fast_mirrors) {
        if let Some(copy) = super::ssd_tier::older_copy_without(id, fm, &kept, &s.journal)? {
            let newer = if copy.side == "ssd" {
                &fm.hdd_side
            } else {
                &fm.ssd_side
            };
            older.insert(
                fm.fs_uuid.clone(),
                json!({"side":copy.side,"certain":copy.certain,"newer":newer}),
            );
        }
    }
    // The folder would stay closed, and the missing SSD would be of no use later.
    let choice = resolved
        .as_ref()
        .filter(|_| growth.as_ref().is_none_or(|loss| match loss.reviewed(id) {
            Some(true) => head.required.iter().filter(|m| m.records_guid != loss.disk).eq(&kept),
            Some(false) => kept == head.required,
            None => false,
        }))
        .filter(|_| {
            let blocked = |w: &Value| {
                w["for"] == "oneSsd"
                    || w["for"] == "unclear" && !apart
                    || w["for"] == "copy" && w["state"] != "ask"
            };
            !waiting.as_ref().is_some_and(blocked)
        })
        .map(|l|json!({"kind":"smart-pool-adjudicate","pool":id,"keep":keep,"confirm":l.name,"requiresOffline":!live}));
    let issued = s.issued_filter()?;
    let shares = super::names::of_pool(id);
    let decision_folders = resolved.as_ref().map(|l| {
        l.folders
            .iter()
            .filter(|f| f.retained_until.is_none())
            .map(|f| {
                let grants: Vec<_> = f.grants.iter().filter(|g| issued(&f.id, g)).collect();
                let (layout_kind, preset, legs, parity_p, affected) =
                    if let Some(fm) = l.fast_mirrors.iter().find(|fm| fm.fs_uuid == f.area) {
                        let missing = fm
                            .ssd_side
                            .iter()
                            .chain(fm.hdd_side.iter())
                            .any(|leg| !keep.contains(&leg));
                        (
                            Some("fastMirror"),
                            None,
                            fm.ssd_side.len() + fm.hdd_side.len(),
                            None,
                            missing,
                        )
                    } else if let Some(ps) = l.parity_sets.iter().find(|ps| ps.fs_uuid == f.area) {
                        let missing = lacks(ps);
                        let p = match ps.policy.recipe {
                            super::policy::Recipe::Parity { p } => Some(p),
                            _ => Some(1),
                        };
                        (Some("parity"), None, ps.members.len(), p, missing)
                    } else {
                        let area = l.areas.iter().find(|a| a.fs_uuid == f.area);
                        let preset = area.map(|a| a.preset);
                        let legs = area.map_or(0, |a| a.legs.len());
                        let missing =
                            area.is_some_and(|a| a.legs.iter().any(|leg| !keep.contains(&leg)));
                        (None, preset, legs, None, missing)
                    };
                json!({
                    "id": f.id,
                    "name": f.name,
                    "share": shares.get(&f.name),
                    "area": f.area,
                    "layout": layout_kind,
                    "preset": preset,
                    "legs": legs,
                    "parityP": parity_p,
                    "affected": affected,
                    "moving": moving.as_ref().filter(|(area, _)| *area == f.area).map(|(_, m)| m),
                    "olderCopy": older.get(&f.area),
                    "snapshots": f.snapshots.len(),
                    "previousVersions": f.previous_versions.unwrap_or(true),
                    "grants": grants,
                })
            })
            .collect::<Vec<_>>()
    });
    let decision_pool_name = resolved
        .as_ref()
        .map(|l| l.name.clone())
        .or_else(|| s.known_name(id));
    let decision_encrypted = resolved
        .as_ref()
        .is_some_and(|l| l.members.iter().any(|m| m.luks.is_some()));
    let resume_creation = !h.settled()
        && !h.preparing()
        && offline
        && members.iter().any(|m| m["state"] == "missing")
        && members.iter().all(|m| {
            matches!(
                m["state"].as_str(),
                Some("current" | "prepared" | "missing")
            )
        })
        && super::create::pending(s, id)?.is_some_and(|job| {
            resolved
                .as_ref()
                .is_some_and(|layout| decided_creation(&job, layout))
        });
    Ok(
        json!({"resumeCreation":resume_creation,"expected":members,"retired":head.retired,"verified":keep,"review":choice,"waiting":waiting,"again":again,"usableAgain":usable,"apart":apart,"needed":needed,"revision":head.revision,"offlineReady":offline,"affected":affected,"poolName":decision_pool_name,"encrypted":decision_encrypted,"folders":decision_folders}),
    )
}

pub(super) fn follow_home(s: &Store, id: &str, l: &super::Layout, home_id: &str) -> Result<()> {
    match l.fast_mirrors.iter().find(|fm| fm.home_id == home_id) {
        Some(fm) => super::ssd_tier::follow_fast_mirror(id, fm, &s.journal, true),
        None => Ok(()),
    }
}

fn fast_mirror<'a>(
    l: &'a super::Layout,
    params: &Value,
) -> Result<&'a super::ssd_tier::FastMirrorRecord> {
    l.fast_mirrors
        .iter()
        .find(|fm| params["homeId"] == fm.home_id)
        .ok_or_else(|| invalid("unknown FastMirror home"))
}

/// How many lost disks a new disk can still replace, and how many of them have
/// no spare of their own in the pool.
fn disks_needed(s: &Store, pool: &str, l: &super::Layout) -> Result<(usize, usize)> {
    let mut lost: Vec<Vec<u64>> = l
        .retired
        .iter()
        .filter(|m| super::parity::rebuild::refusal(l, &m.records_guid).is_none())
        .filter_map(|m| {
            let mut legs = super::topology::replacement_legs(pool, l, &m.records_guid).ok()?;
            legs.extend(lost_half(s, pool, l, &json!(m.records_guid)).ok());
            Some(legs)
        })
        .collect();
    let mut spares = Vec::new();
    for m in l
        .members
        .iter()
        .filter(|m| !super::topology::member_in_use(l, &m.records_guid))
    {
        let (_, free) = super::provision::report(pool, m)?;
        spares.push(super::placement::Space {
            member: m.records_guid.clone(),
            disk_bytes: m.disk.size_bytes,
            free_extents: free,
            reserved_extents: 0,
        });
    }
    // The largest first, because few spares have room for it.
    lost.sort_by_key(|legs| std::cmp::Reverse(legs.iter().sum::<u64>()));
    let needed = lost
        .iter()
        .filter(|legs| {
            let fits = |s: &super::placement::Space| {
                super::topology::fits(s, legs.iter().copied()).is_ok()
            };
            let spare = spares.iter().position(fits);
            spare.map(|i| spares.remove(i)).is_none()
        })
        .count();
    Ok((lost.len(), needed))
}

/// The disks of the Fast mirror half that was replaced last, and the new one.
const HALF_MOVED: &str = "fast-half-moved";

/// The disk that already took over the Fast mirror half of this lost disk.
fn half_moved_to(s: &Store, pool: &str, lost: &str) -> Result<Option<String>> {
    let path = format!("pools/{pool}/{HALF_MOVED}");
    if !s.journal.exists(&path)? {
        return Ok(None);
    }
    let (old, new): (BTreeSet<String>, String) = s.journal.single(&path)?;
    Ok(old.contains(lost).then_some(new))
}

fn side_of<'a>(f: &'a super::ssd_tier::FastMirrorRecord, side: &str) -> &'a BTreeSet<String> {
    if side == "ssd" {
        &f.ssd_side
    } else {
        &f.hdd_side
    }
}

/// The Fast mirror half that was on this lost disk alone. One new disk can
/// take it over together with the other parts of the lost disk.
fn half_on<'a>(
    l: &'a super::Layout,
    lost: &str,
) -> Option<(&'a super::ssd_tier::FastMirrorRecord, &'static str)> {
    if !l.retired.iter().any(|m| m.records_guid == lost) {
        return None;
    }
    let open = |f: &&super::ssd_tier::FastMirrorRecord| !l.home_given_up(&f.fs_uuid);
    let mut halves = (l.fast_mirrors.iter().filter(open))
        .flat_map(|f| [(f, "ssd"), (f, "hdd")])
        .filter(|(f, side)| side_of(f, side).contains(lost));
    let (f, side) = halves.next()?;
    (halves.next().is_none() && side_of(f, side).len() == 1).then_some((f, side))
}

/// The layout as it is once [`half_on`] has a new disk.
fn without_half(l: &super::Layout, lost: &Value) -> super::Layout {
    let mut rest = l.clone();
    if let Some((half, side)) = lost.as_str().and_then(|lost| half_on(l, lost)) {
        for f in (rest.fast_mirrors.iter_mut()).filter(|f| f.home_id == half.home_id) {
            if side == "ssd" {
                f.ssd_side.clear();
            } else {
                f.hdd_side.clear();
            }
        }
    }
    rest
}

/// The room that the half on this lost disk needs, if it can be replaced now.
fn lost_half(s: &Store, pool: &str, l: &super::Layout, lost: &Value) -> Result<u64> {
    let (f, side) = (lost.as_str())
        .and_then(|lost| half_on(l, lost))
        .ok_or_else(|| invalid("no Fast mirror half on this disk"))?;
    super::ssd_tier::verify_degraded_fast_mirror_for_replace(pool, f, side, false)?;
    let journal_mib = s.admission_ledger()?.default_journal_mib;
    super::ssd_tier::replacement_side_bytes(pool, f, side, journal_mib, &l.members)
}

/// The repair of the Fast mirror half that comes before this replacement.
fn half_request(pool: &str, l: &super::Layout, params: &Value) -> Option<Value> {
    let (f, side) = half_on(l, params["member"].as_str()?)?;
    Some(json!({
        "pool": pool,
        "homeId": f.home_id,
        "side": side,
        "replacementMembers": [params["target"]],
    }))
}

/// Whether nothing but the repaired half differs from what the owner confirmed.
fn same_beside_half(reviewed: &Value, current: &Value, request: &Value) -> bool {
    let with = |plan: &Value, half: &super::ssd_tier::FastMirrorRecord| {
        let mut plan = plan.clone();
        let mut l: super::Layout = serde_json::from_value(plan["layout"].take()).ok()?;
        let f = (l.fast_mirrors.iter_mut()).find(|f| request["homeId"] == f.home_id)?;
        *f = half.clone();
        plan["layout"] = json!(l);
        Some(plan)
    };
    let half = |plan: &Value| {
        let l: super::Layout = serde_json::from_value(plan["layout"].clone()).ok()?;
        (l.fast_mirrors.into_iter()).find(|f| request["homeId"] == f.home_id)
    };
    let (Some(old), Some(new)) = (half(reviewed), half(current)) else {
        return false;
    };
    let side = request["side"].as_str().unwrap_or_default();
    let other = if side == "ssd" { "hdd" } else { "ssd" };
    json!(side_of(&new, side)) == request["replacementMembers"]
        && side_of(&new, other) == side_of(&old, other)
        && new.fs_uuid == old.fs_uuid
        && with(reviewed, &new).is_some_and(|plan| same_without_cache(&plan, current, ""))
}

/// Apps and VMs have no storage in the homes that these steps change.
fn without_workloads(pool: &str, steps: &Value) -> Result<()> {
    let steps: Vec<super::jobs::Step> = serde_json::from_value(steps.clone()).map_err(invalid)?;
    let used = steps.iter().any(|step| {
        matches!(step, super::jobs::Step::Reconfigure { area, .. }
            if super::writers::cohort::Cohort::lookup_home(pool, area)
                .is_some_and(|c| c.hosts_workloads()))
    });
    require(!used, WRITERS_ACTIVE_REFUSAL)
}

/// What has to happen before the copies on this lost disk can be made again.
pub(super) fn before_repair(l: &super::Layout, lost: &String) -> Option<&'static str> {
    if l.fast_mirrors
        .iter()
        .filter(|f| !l.home_given_up(&f.fs_uuid))
        .any(|f| f.ssd_side.contains(lost) || f.hdd_side.contains(lost))
    {
        return Some("Repair the Fast mirror first, then the other folders on the lost disk.");
    }
    l.cache_attachments
        .iter()
        .any(|c| c.cache_members.contains(lost))
        .then_some(
            "Turn off the SSD cache first, then the other folders on the lost SSD can be repaired.",
        )
}

fn is_disk_of(
    durable: &crate::storage::state::Durable,
    entry: &enzimos_server_protocol::StorageDisk,
    m: &super::Member,
) -> bool {
    entry.disk.id == m.disk.id
        && entry.disk.serial == m.disk.serial
        && !entry.by_id.is_empty()
        && !entry.identity_shared
        && !durable.is_given_to_vm(entry)
}

#[test]
fn a_lost_disk_that_a_vm_was_given_is_not_the_pools_own_any_more() {
    let m = super::tests::member(1);
    let entry = serde_json::from_value(json!({
        "disk": {"name": "none", "id": m.disk.id, "model": "", "serial": m.disk.serial,
            "sizeBytes": 1, "rotational": true, "transport": "", "health": "unknown",
            "healthNotes": [], "temperatureCelsius": 0, "asleep": false, "slot": null},
        "role": {"kind": "inUse", "reason": "Smart Pool member or recovery disk"},
        "byId": m.disk.by_id,
    }))
    .unwrap();
    let mut durable = crate::storage::state::Durable::default();
    assert!(is_disk_of(&durable, &entry, &m));
    durable.vm_disks = vec![crate::storage::state::VmDisks {
        behind: [m.disk.id.clone()].into(),
        ..Default::default()
    }];
    assert!(!is_disk_of(&durable, &entry, &m));
    // Without the virtual machine only the disk itself tells.
    let mut now = json!({"pttype": "gpt", "fstype": null, "children": [
        {"partuuid": m.records_guid, "fstype": null, "uuid": null},
        {"partuuid": m.data_guid, "fstype": "LVM2_member", "uuid": m.pv_uuid},
    ]});
    let group = super::provision::vg("pool", &m);
    let own = format!(
        "{}|{}|{}|1|512|37|enz_vg|0|local",
        m.pv_uuid, group, m.vg_uuid
    );
    // Same GPT and PV, but another group, possibly even with the same name.
    for (row, expected) in [
        (own.clone(), true),
        (own.replace(&group, "foreign"), false),
        (own.replace(&m.vg_uuid, "foreign"), false),
        (String::new(), false),
    ] {
        super::linux::fixture::with_pvs(row, || {
            assert_eq!(super::returned::holds_member("pool", &now, &m), expected);
        });
    }
    let mut extra = now.clone();
    extra["children"]
        .as_array_mut()
        .unwrap()
        .push(json!({"fstype": "ext4"}));
    assert!(!super::returned::holds_member("pool", &extra, &m));
    now["children"][0]["fstype"] = json!("ext4");
    assert!(!super::returned::holds_member("pool", &now, &m));
    now["children"][0]["fstype"] = Value::Null;
    now["children"][1] = json!({"partuuid": m.data_guid, "fstype": "ntfs", "uuid": "1"});
    assert!(!super::returned::holds_member("pool", &now, &m));
}

/// Whether the disk of this lost member can be erased and added again.
fn reusable(
    s: &Store,
    pool: &str,
    l: &super::Layout,
    m: &super::Member,
    entry: &enzimos_server_protocol::StorageDisk,
) -> Result<bool> {
    Ok(super::provision::needed_from(s, pool, l, m)?.is_none()
        && !crate::storage::silent::gone(&entry.by_id)
        && !super::returned::still_holds(entry, l, &s.left_before()?)
        && super::returned::still_ours(s, pool, entry, l))
}

/// A lost disk of this pool that is connected again. It is offered whatever has
/// to be repaired first, because there may be no other disk for its place.
pub(super) fn returned_disk(
    s: &Store,
    state: &StateFiles,
    pool: &str,
    l: &super::Layout,
) -> Result<Option<String>> {
    let waits = |m: &&super::Member| {
        super::topology::member_in_use(l, &m.records_guid) && !added_again(l, m)
    };
    let lost: Vec<_> = l.retired.iter().filter(waits).collect();
    if lost.is_empty() {
        return Ok(None);
    }
    let durable = state.durable_checked()?;
    for entry in &crate::storage::inventory::gather_with(&durable, Some(s))? {
        for m in lost.iter().filter(|m| is_disk_of(&durable, entry, m)) {
            if reusable(s, pool, l, m, entry)? {
                return Ok(Some(entry.disk.id.clone()));
            }
        }
    }
    Ok(None)
}

fn added_again(l: &super::Layout, m: &super::Member) -> bool {
    l.members.iter().any(|new| is_same_disk(&new.disk, &m.disk))
}

fn is_same_disk(a: &PlannedDisk, b: &PlannedDisk) -> bool {
    a.id == b.id && a.serial == b.serial && !a.serial.is_empty()
}

/// Folders that lost too many disks, with the disks that had their parts.
fn given_up_folders(l: &super::Layout) -> Vec<[String; 2]> {
    let homes: BTreeSet<&str> = l.homes().filter(|home| l.home_given_up(home)).collect();
    let mut all = Vec::new();
    for home in homes {
        let names = l.folders.iter().filter(|f| f.area == home);
        let names = names.map(|f| match f.retained_until {
            Some(_) => format!("“{}” (deleted)", f.name),
            None => format!("“{}”", f.name),
        });
        let mut folders = names.collect::<Vec<_>>().join(", ");
        if folders.is_empty() {
            folders = "A part of this pool without folders".into();
        }
        let gone = l.retired.iter().map(|m| m.records_guid.as_str());
        let gone = gone.filter(|id| l.home_uses(home, |m| m == *id));
        all.push([folders, l.disk_names(gone)]);
    }
    all
}

/// Whether a change is about a folder that lost too many disks.
pub(super) fn aims_at_lost(l: &super::Layout, params: &Value) -> bool {
    let folder = l.folders.iter().find(|f| params["folder"] == f.id);
    let set = (l.parity_sets.iter()).find(|p| params["homeId"] == p.home_id);
    let area = (folder.map(|f| f.area.as_str()))
        .or(set.map(|p| p.fs_uuid.as_str()))
        .or(params["area"].as_str());
    area.is_some_and(|area| l.home_given_up(area))
}

/// Why a pool can't be changed although no other folder needs a disk.
fn only_lost(l: &super::Layout) -> String {
    let lost = given_up_folders(l).into_iter().map(|[folders, disks]| {
        format!("{folders} can't be opened any more, because more of its disks are gone than it can do without: {disks}. ")
    });
    lost.collect::<String>() + "In a pool with such a folder this can't be done for now."
}

/// Says which folders no repair brings back, whatever else has to be done.
fn tell_given_up(item: &Value, recovery: &mut Value) {
    let told = item["repair"]["closed"] == true || item["repair"]["action"] == "discard-fast";
    let Some(reason) = recovery["reason"].as_str().filter(|_| !told) else {
        return;
    };
    let all = item["givenUp"].as_array().into_iter().flatten();
    let all = all.filter_map(|f| {
        let (folders, disks) = (f[0].as_str()?, f[1].as_str()?);
        Some(format!(" {folders} can't be repaired with a new disk, because more of its disks are gone than it can do without: {disks}. It stays closed, and its other parts stay on the disks."))
    });
    let reason = reason.to_owned() + &all.collect::<String>();
    recovery["reason"] = json!(reason);
}

pub(super) fn repair_choice(
    s: &Store,
    state: &StateFiles,
    pool: &str,
    l: &super::Layout,
) -> Result<Value> {
    use super::parity::rebuild;
    if s.fast_mirror_fills(pool)?
        || s.fast_mirror_replacement(pool)?.is_some() && super::pool_busy(pool)
        || super::refilling(pool)
    {
        return Ok(json!({"action":"repairing"}));
    }
    let mut empty = None;
    let mut kept = None;
    for a in l.areas.iter().filter(|a| super::discard::is_lost(l, a)) {
        match super::discard::empty(s, pool, l, a) {
            Some(why) => empty = empty.or(Some((a, why))),
            None if a.preset == enzimos_server_protocol::SmartPreset::Fast => {
                let folders = l.folders.iter().filter(|f| f.area == a.fs_uuid);
                let mut names: Vec<_> = folders.map(|f| f.name.as_str()).collect();
                names.sort_unstable();
                names.dedup();
                let folders = names.join(", ");
                let back = super::discard::back(l, a)?;
                if !back.is_empty() {
                    let disks = back
                        .into_iter()
                        .map(disk_name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let reason = format!(
                        "{disks} is connected again. The pool goes on without it, but it may still have the files of {folders}. To give these files up for good, take the disk out. This page then offers to remove the folders."
                    );
                    // The other folders can be repaired meanwhile.
                    kept = kept.or(Some(json!({"action":"inspect","reason":reason})));
                    continue;
                }
                let gone = a.legs.iter().map(String::as_str);
                let gone = gone.filter(|id| l.retired.iter().any(|m| m.records_guid == *id));
                return Ok(
                    json!({"action":"discard-fast","area":a.fs_uuid,"folders":folders,"disk":l.disk_names(gone),"last":l.homes().count() == 1}),
                );
            }
            None => {}
        }
    }
    if let Some((a, why)) = empty {
        // Removing it closes the folders, so a mirror gets its new disk first.
        let mut mirrors = l
            .fast_mirrors
            .iter()
            .filter(|f| !l.home_given_up(&f.fs_uuid));
        let mirror = mirrors.any(|f| {
            a.legs
                .iter()
                .any(|id| l.lost(id) && (f.ssd_side.contains(id) || f.hdd_side.contains(id)))
        });
        if mirror {
            return Ok(
                json!({"action":"inspect","reason":"Repair the Fast mirror first, then the other folders on the lost disk."}),
            );
        }
        let unreadable = why == super::discard::Empty::Recorded;
        return Ok(
            json!({"action":"discard-fast","area":a.fs_uuid,"empty":true,"unreadable":unreadable}),
        );
    }
    let mut lost = l.retired.iter().filter(|m| {
        l.areas
            .iter()
            .any(|a| a.legs.contains(&m.records_guid) && !l.home_given_up(&a.fs_uuid))
            || !rebuild::affected(l, &m.records_guid).is_empty()
    });
    // A folder that can't be saved must not keep the others from their repair.
    let repairable = |m: &&super::Member| rebuild::refusal(l, &m.records_guid).is_none();
    let Some(m) = lost.clone().find(repairable).or_else(|| lost.next()) else {
        let closed = l.homes().any(|home| l.home_given_up(home));
        let mut others = l.homes().filter(|home| !l.home_given_up(home));
        let whole = !others.any(|home| l.home_degraded(home));
        return Ok(kept
            .or_else(|| closed.then(|| json!({"action":"inspect","closed":true,"whole":whole})))
            .unwrap_or_default());
    };
    let inspect = |reason: &str| Ok(json!({"action":"inspect","reason":reason}));
    if m.disk.serial.is_empty() {
        return inspect(
            "The failed disk has no recorded serial. Check its identity at the console before repair.",
        );
    }
    let parity = rebuild::affected(l, &m.records_guid);
    if let Some(reason) = rebuild::refusal(l, &m.records_guid) {
        return inspect(reason);
    }
    let mut rest = std::borrow::Cow::Borrowed(l);
    let mut half = None;
    if let Some((_, side)) = half_on(l, &m.records_guid)
        && let Ok(bytes) = lost_half(s, pool, l, &json!(m.records_guid))
    {
        half = Some((side, bytes));
        rest = std::borrow::Cow::Owned(without_half(l, &json!(m.records_guid)));
    }
    if let Some(reason) = before_repair(&rest, &m.records_guid) {
        return inspect(reason);
    }
    let of_kind = |d: &super::Member| {
        half.is_none_or(|(side, _)| {
            (detect_member_media(d) == super::preview::MediaKind::Ssd) == (side == "ssd")
        })
    };
    let moved_to = half_moved_to(s, pool, &m.records_guid)?;
    let in_mirror = (l.fast_mirrors.iter())
        .any(|f| f.ssd_side.contains(&m.records_guid) || f.hdd_side.contains(&m.records_guid));
    let Ok(mut legs) = super::topology::replacement_legs(pool, l, &m.records_guid) else {
        return inspect(
            "The surviving filesystems or their disk mappings could not be verified. Check mounts at the console.",
        );
    };
    legs.extend(half.map(|(_, bytes)| bytes));
    let mut targets = Vec::new();
    let mut rejoin = Vec::new();
    let holds_a_copy = |d: &super::Member| {
        let both = [&m.records_guid, &d.records_guid];
        l.areas
            .iter()
            .any(|a| both.iter().all(|id| a.devices.contains_key(*id)))
            || parity
                .iter()
                .any(|set| !rebuild::slices(set, &d.records_guid).is_empty())
    };
    // The lost disk itself can have been added again for another part already.
    for spare in l.members.iter().filter(|d| {
        !super::topology::member_in_use(l, &d.records_guid)
            || (is_same_disk(&d.disk, &m.disk) || moved_to.as_ref() == Some(&d.records_guid))
                && !holds_a_copy(d)
    }) {
        if !of_kind(spare) {
            continue;
        }
        let (_, free) = super::provision::report(pool, spare)?;
        let space = super::placement::Space {
            member: spare.records_guid.clone(),
            disk_bytes: spare.disk.size_bytes,
            free_extents: free,
            reserved_extents: 0,
        };
        if super::topology::fits(&space, legs.iter().copied()).is_err() {
            continue;
        }
        let same = parity.is_empty()
            && half.is_none()
            && moved_to.as_ref() != Some(&spare.records_guid)
            && spare.disk.id == m.disk.id;
        let params = json!({"member":m.records_guid,"target":spare.records_guid,"confirm":m.disk.serial,"acceptSingleSurvivor":true});
        super::topology::plan(&rest, &params, "smart-pool-disk-replace")?;
        if same {
            rejoin.push(&spare.records_guid)
        } else {
            targets.push(&spare.records_guid)
        }
    }
    let stopped = super::absence::stopped(&s.journal, pool)?.contains(&m.records_guid);
    let mut candidates = Vec::new();
    let mut needed = None;
    let mut returned = None;
    let action = if !rejoin.is_empty() {
        targets = rejoin;
        "rejoin"
    } else if !targets.is_empty() {
        "replace"
    } else {
        if l.members.len() >= 32 {
            return inspect(
                "The pool has 32 members and no suitable spare. Check the disk layout at the console.",
            );
        }
        let durable = state.durable_checked()?;
        let inventory = crate::storage::inventory::gather_with(&durable, Some(s))?;
        for entry in &inventory {
            if is_disk_of(&durable, entry, m) {
                if !added_again(l, m) && reusable(s, pool, l, m, entry)? {
                    candidates.push(entry.disk.id.clone());
                    returned = Some(entry.disk.id.clone());
                }
                continue;
            }
            let Ok(disks) = crate::storage::pools::select_empty(
                std::slice::from_ref(&entry.disk.id),
                &inventory,
            ) else {
                continue;
            };
            let disk = &disks[0];
            if disk.serial.is_empty() || l.members.iter().any(|x| x.disk.id == disk.id) {
                continue;
            }
            // Only size and the validated GUID enter the blank extent ledger.
            let mut prospective = m.clone();
            prospective.disk = disk.clone();
            if !of_kind(&prospective) {
                continue;
            }
            if super::topology::fits(
                &super::provision::blank_space(&prospective),
                legs.iter().copied(),
            )
            .is_ok()
            {
                candidates.push(disk.id.clone());
            }
        }
        needed = Some(disks_needed(s, pool, l)?);
        if candidates.is_empty() {
            return Ok(json!({
                "action": "inspect",
                "needed": needed,
                "reason": "No suitable disk is available. Connect an unused disk with a unique identity, a serial and enough capacity for all copies and reserves.",
            }));
        }
        "add"
    };
    let mut may_be_damaged = false;
    for set in &parity {
        may_be_damaged |= rebuild::may_be_damaged(&s.journal, pool, set)?;
    }
    let single = super::topology::single_survivor(l, &m.records_guid);
    let mut offline = Vec::new();
    let mut may_close = Vec::new();
    for f in l
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none() && !l.home_given_up(&f.area))
    {
        if let Some(set) = parity.iter().find(|set| set.fs_uuid == f.area) {
            if rebuild::may_stay_open(s, pool, l, set, &m.records_guid).unwrap_or(false) {
                may_close.push(&f.name);
            } else {
                offline.push(&f.name);
            }
        } else if l
            .areas
            .iter()
            .any(|a| a.fs_uuid == f.area && a.legs.contains(&m.records_guid))
        {
            if super::topology::may_stay_open(l, &m.records_guid) {
                may_close.push(&f.name);
            } else {
                offline.push(&f.name);
            }
        }
    }
    let name = format!("{} ({})", m.disk.model.trim(), m.disk.serial);
    Ok(json!({
        "action": action,
        "disk": name,
        "candidates": candidates,
        "needed": needed,
        "returned": returned,
        "member": m.records_guid,
        "targets": targets,
        "single": single,
        "mayBeDamaged": may_be_damaged,
        "unreliable": s.unreliable(pool)?.contains(&m.records_guid),
        "stopped": stopped.then_some(&name),
        "mirrorDone": moved_to.filter(|to| !in_mirror && targets.contains(&to)),
        "offline": offline,
        "mayClose": may_close,
    }))
}

/// The disk of a mirror or a pool without copies is being filled.
const COPY: &str = "copy";

/// The records can't be read as a layout while a disk is being filled, so the
/// inventory from before is shown.
pub(crate) fn keep_inventory(status: &mut Value, before: &Value) {
    let before = before["pools"].as_array().into_iter().flatten();
    let before: Vec<_> = before.collect();
    for pool in status["pools"].as_array_mut().into_iter().flatten() {
        if pool["rebuild"]["stage"] != COPY {
            continue;
        }
        if let Some(old) = before.iter().find(|old| old["pool"] == pool["pool"]) {
            for key in ["inventory", "space", "encryption"] {
                if !old[key].is_null() {
                    pool[key] = old[key].clone();
                }
            }
        }
    }
}

/// What was read before the key was accepted would ask for it again. It is
/// shown until the pool can be read, which can take a minute.
pub(crate) fn unlocked(status: &mut Value, pool: &str) {
    let mut pools = status["pools"].as_array_mut().into_iter().flatten();
    if let Some(row) = pools.find(|row| row["pool"] == pool && row["recordState"] == "locked") {
        row["recordState"] = json!(OPENING);
        row["encryption"]["locked"] = json!(false);
        row["recovery"] = guidance(row);
        row["recovery"]["reason"] = json!("Unlocked. Starting the pool…");
    }
}

#[test]
fn an_accepted_key_is_not_asked_for_again() {
    let locked = |pool| json!({"pool":pool,"recordState":"locked","encryption":{"locked":true}});
    let mut status = json!({"pools":[locked("other"),locked("mine")]});
    unlocked(&mut status, "mine");
    assert_eq!(status["pools"][0], locked("other"));
    let mine = &status["pools"][1];
    assert_eq!(mine["recordState"], OPENING);
    assert_eq!(mine["encryption"]["locked"], false);
    assert_eq!(mine["recovery"]["reason"], "Unlocked. Starting the pool…");
}

/// What to tell the owner about a running or stopped parity repair.
fn rebuild_guidance(r: &Value) -> (&'static str, &'static str, String, &'static str) {
    if r["stage"] == COPY {
        return (
            "changing",
            "Files are being copied to a disk of this pool.",
            "This can take hours. Keep all disks of this pool connected. Other pools work as usual."
                .into(),
            "The server goes on by itself, also after a restart.",
        );
    }
    let names = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let folders = names(&r["folders"]).join(", ");
    if r["retryingRead"] == true {
        return (
            "inspect",
            "The repair stopped because another disk could not read part of its data.",
            "The server will try again to open the readable files. Copy them to another place when they open.".into(),
            "You can remove the affected folder if you no longer need it.",
        );
    }
    if r["unreadable"] == true {
        let files = names(&r["findings"]["examples"]);
        let detail = if files.is_empty() {
            "The server could not identify which files are affected.".into()
        } else {
            format!("Files that could not be read include {}.", files.join(", "))
        };
        return (
            "inspect",
            "The repair stopped because another disk could not read part of its data.",
            format!(
                "{detail} Copy the files you can open to another place. Restore damaged files from a backup."
            ),
            "The new disk cannot replace missing data.",
        );
    }
    if r["broken"] == true {
        return (
            "inspect",
            if r["findings"]["unsaved"] == true {
                "The newest saves were damaged when the power was lost, and are missing."
            } else {
                "The folder structure was damaged when the power was lost."
            },
            "Copy everything you can still open to another place. The repair has stopped so that nothing more is lost.".into(),
            "The folders stay read-only.",
        );
    }
    if r["review"] == true {
        let count = |key: &str| r["findings"][key].as_u64().unwrap_or(0);
        let (damaged, unchecked, unlisted) =
            (count("damaged"), count("unchecked"), count("unlisted"));
        let mut text = String::new();
        if damaged > 0 {
            let some = names(&r["findings"]["examples"]);
            text += &format!(
                "These files can't be read correctly any more: {}",
                some.join(", ")
            );
            text += &match damaged - some.len() as u64 {
                0 => ". ".into(),
                more => format!(" and {more} more. "),
            };
        }
        if unchecked > 0 {
            text += &match unchecked {
                1 => "One file couldn't be checked, because it has no checksums. ".into(),
                n => format!("{n} files couldn't be checked, because they have no checksums. "),
            };
            text += "Apps and VM disks among them may be damaged. Compare them with a backup if you have one. ";
        }
        text += &match (unlisted, unchecked) {
            (0, 0) => "All other files are fine and can be opened. ".into(),
            (0, _) => String::new(),
            (n, _) => format!("{n} more files are affected and don't fit on the list. "),
        };
        let changed = r["changed"] == true;
        text += match (damaged > 0, changed) {
            (true, true) => "Continue, then replace the damaged files from a backup.",
            (true, _) => "Continue the repair, then replace the damaged files from a backup.",
            (_, true) => "Open these files to check them, then continue.",
            _ => "Open these files to check them, then continue the repair.",
        };
        return (
            "continue-repair",
            if changed && damaged > 0 {
                "The disks were changed, but some files are damaged."
            } else if changed {
                "The disks were changed, but some files may be damaged."
            } else if damaged > 0 {
                "Some files were damaged when the power was lost."
            } else {
                "Some files may have been damaged when the power was lost."
            },
            text,
            if changed {
                "Saving is possible again after a last check."
            } else {
                "The folders go offline again while the new disk is rebuilt."
            },
        );
    }
    if let Some(reason) = r["failed"].as_str() {
        let end = if reason.ends_with('.') { "" } else { "." };
        if r["changed"] == true {
            return (
                "continue-repair",
                "The disks were changed, but the check of the files has stopped.",
                format!("{reason}{end} Check the new disk and the remaining disks, then continue."),
                "Saving is possible again after the check.",
            );
        }
        return (
            "continue-repair",
            "The repair has stopped.",
            format!("{reason}{end} Check the new disk and the remaining disks, then continue."),
            "The server checks what still needs to be done.",
        );
    }
    if let Some(by) = r["usedBy"].as_str() {
        let by = if by.is_empty() { "A program" } else { by };
        return (
            "repairing",
            "The new disk is filled, but the repair has to wait.",
            format!(
                "{by} still has files in {folders} open on the server. The repair continues by itself when they are closed, or after a restart."
            ),
            "Saving is possible again after the repair.",
        );
    }
    if r["stage"] == "check" && r["again"] != true && (r["changed"] != true || folders.is_empty()) {
        return (
            "repairing",
            "Checking the disks and files.",
            format!(
                "{}The check starts again by itself after a restart.",
                if folders.is_empty() {
                    String::new()
                } else {
                    format!("Checking {folders}. ")
                }
            ),
            "The folder list shows where you can save.",
        );
    }
    if r["changed"] == true {
        return (
            "repairing",
            "The disks were changed. All files are being checked.",
            format!(
                "You can open {}, but not save there until the check is finished. It starts again by itself after a restart.",
                if folders.is_empty() {
                    "the folders"
                } else {
                    &folders
                }
            ),
            "Saving is possible again after the check.",
        );
    }
    let percent = r["percent"].as_u64();
    let again = r["again"] == true;
    let stage = match (r["stage"].as_str(), percent) {
        (Some("check"), _) => "Checking all files before saving is allowed again.".to_owned(),
        (Some("rebuild"), Some(n)) => {
            let left = match r["etaSeconds"].as_u64().map(|s| s.div_ceil(60)) {
                None => String::new(),
                Some(0 | 1) => ", about 1 minute left".into(),
                Some(m @ 2..=90) => format!(", about {m} minutes left"),
                Some(m) => format!(", about {} hours left", m.div_ceil(60)),
            };
            format!("Rebuilding: {n}% done{left}.")
        }
        (_, Some(n)) => format!("Preparing the new disk: {n}% done."),
        _ if again => "Preparing the disk.".into(),
        _ => "Preparing the new disk.".into(),
    };
    let readable = names(&r["readable"]);
    let mut offline = String::new();
    if !readable.is_empty() {
        offline = format!(
            " You can open {} now, but only save there again after the repair.",
            readable.join(", ")
        );
    }
    let mut others = names(&r["folders"]);
    others.retain(|f| !readable.contains(f));
    if !others.is_empty() {
        offline += if r["closedForRepair"] == true {
            " These folders are closed for the repair: "
        } else {
            " Folders being repaired: "
        };
        offline += &format!("{}.", others.join(", "));
    }
    (
        "repairing",
        if again {
            "A disk that was disconnected missed saves. Its part of some folders is being rebuilt from the other disks."
        } else {
            "The lost disk is being replaced."
        },
        format!("{stage}{offline} The repair continues by itself after a restart."),
        "The folder list shows where you can save.",
    )
}

/// A disk is copied to a new one while the pool stays in use.
fn beside_guidance(r: &Value) -> (&'static str, String, String, &'static str) {
    let effect = "All folders stay open.";
    if let Some(why) = r["problem"].as_str() {
        let why = match why {
            "newDisk" => "The new disk stopped working.",
            "stalled" => "The copy to the new disk doesn't go on.",
            why => why,
        };
        return (
            "resume-reshape",
            "Replacing the disk has stopped.".into(),
            format!("{why} Continue, or cancel the replacement."),
            effect,
        );
    }
    let percent = r["percent"]
        .as_u64()
        .map(|n| format!(": {n}% done"))
        .unwrap_or_default();
    let stage = match r["stage"].as_str() {
        Some("cancel") => "The new disk is taken out again".to_owned(),
        Some("prepare") => format!("Preparing the new disk{percent}"),
        Some("change") => format!("Copying to the new disk{percent}"),
        Some("wait") => "The copy waits until the pool is ready for it".into(),
        _ => "Finishing the replacement".to_owned(),
    };
    (
        "changing",
        "A disk of this pool is being replaced.".into(),
        format!("{stage}. The old disk stays in use until the copy is done."),
        effect,
    )
}

/// What to tell the owner about a running or stopped change of a parity set.
fn reshape_guidance(r: &Value) -> (&'static str, String, String, &'static str) {
    if r["beside"] == true {
        return beside_guidance(r);
    }
    let names: Vec<&str> = r["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let folders = if names.is_empty() {
        "the parity folders".to_owned()
    } else {
        names.join(", ")
    };
    let what = match r["change"].as_str() {
        Some("Shrink") => "Removing a disk from",
        Some("Replace") => "Replacing a disk of",
        Some("Dual") => "Adding a second parity disk to",
        _ => "Adding a disk to",
    };
    let effect = "Saving is possible again after a full check of these folders.";
    if r["running"] == true {
        let percent = r["percent"]
            .as_u64()
            .map(|n| format!(": {n}% done"))
            .unwrap_or_default();
        let (reason, stage) = match r["stage"].as_str() {
            Some("cancel") => (
                format!("{what} {folders} is being cancelled."),
                "Checking all files".to_owned(),
            ),
            stage => (
                format!("{what} {folders} is in progress."),
                match stage {
                    Some("prepare") => format!("Preparing the new disk{percent}"),
                    Some("change") => format!("Spreading the files over the disks{percent}"),
                    _ => "Checking all files".to_owned(),
                },
            ),
        };
        return (
            "changing",
            reason,
            format!("{stage}. Offline until this is finished: {folders}."),
            effect,
        );
    }
    let one = |key: &str| {
        let disks = r[key].as_array().filter(|disks| disks.len() == 1);
        disks.and_then(|disks| disks[0].as_str())
    };
    // The change needs all disks of the set, unless the pool went on without one.
    let bad = match (one("stopped"), one("behind")) {
        (Some(disk), None) => Some(format!("{disk} stopped working.")),
        (None, Some(disk)) => Some(format!(
            "{disk} missed saves, so {folders} can't use it now."
        )),
        _ => None,
    };
    if let Some(reason) = bad {
        let first = "Shut the server down, take out only this disk and start again. Then continue without it";
        let text = if r["prepared"] == true {
            format!("{first}. The disk change then goes on. Offline until then: {folders}.")
        } else {
            format!("{first} and cancel the disk change. No files were changed.")
        };
        return ("resume-reshape", reason, text, effect);
    }
    if r["incomplete"] == true && r["prepared"] != true && r["canCancel"] == true {
        return (
            "resume-reshape",
            format!("{what} {folders} can't go on, because a disk was left out of the pool."),
            "Cancel it. No files were changed. Then you can replace the disk that was left out."
                .into(),
            effect,
        );
    }
    let failed = r["failed"] == true;
    let reason = if failed {
        format!("{what} {folders} has stopped because of a problem.")
    } else {
        format!("{what} {folders} was interrupted.")
    };
    let connected = if failed {
        " Check that all disks are connected first."
    } else {
        ""
    };
    let text = if r["prepared"] == true {
        format!(
            "The disks are already being changed, so this can only be continued. Offline until then: {folders}.{connected}"
        )
    } else if r["canCancel"] == true {
        format!(
            "No files were changed. You can open {folders}, but not save there until you continue or cancel. If you cancel, the disks stay as they were before.{connected}"
        )
    } else {
        format!("No files were changed.{connected}")
    };
    ("resume-reshape", reason, text, effect)
}

/// A check cannot reopen a mirror whose other disk is missing. Leave
/// replacement to the mirror's own controls until that side is back.
fn after_failed_save(inventory: &Value) -> Value {
    if inventory["fastMirrorStatus"]
        .as_array()
        .is_some_and(|mirrors| {
            mirrors.iter().any(|m| {
                m["nextAction"] == "replace-side"
                    && matches!(m["missingSide"].as_str(), Some("ssd" | "hdd"))
                    && (m["rebuildInPlace"] != true || m["stopped"][0].is_string())
            })
        })
    {
        json!({"action":"inspect","checkAfterMirror":true,"reason":"Repair the Fast mirror first, then check the files."})
    } else {
        json!({"action":"scrub"})
    }
}

/// Folders whose file system stopped and that have no copy on another disk.
fn only_readable(s: &Store, pool: &str, l: &super::Layout) -> Result<Option<Value>> {
    let stopped = super::damage::file_system_errors(&s.journal, pool)?;
    let alone = l.areas.iter().filter(|a| {
        stopped.contains(&a.fs_uuid)
            && a.legs.len() == 1
            && !a.legs.iter().any(|id| l.lost(id))
            // Nothing opens these again before a check.
            && l.caches(&a.fs_uuid).next().is_none()
    });
    let (mut disks, mut folders) = (BTreeSet::new(), Vec::new());
    let (mut open, mut unread) = (true, 0);
    for a in alone {
        let of = |f: &&super::Folder| f.area == a.fs_uuid && f.retained_until.is_none();
        let own: Vec<_> = l.folders.iter().filter(of).collect();
        if own.is_empty() {
            continue;
        }
        let root = super::activation::path(pool, &a.fs_uuid);
        open &= super::readiness::mount_id(&root)
            .is_ok_and(|mount| super::damage::reopened(pool, &a.fs_uuid, mount))
            && own.iter().all(|f| {
                f.grants.is_empty() || super::readiness::published(&f.id).unwrap_or(false)
            });
        unread += own.iter().map(|f| super::audit::unread(&f.id)).sum::<u64>();
        folders.extend(own.iter().map(|f| f.name.as_str()));
        disks.insert(l.disk_names(a.legs.iter().map(String::as_str)));
    }
    let disks = disks.into_iter().collect::<Vec<_>>().join(", ");
    Ok((!folders.is_empty())
        .then(|| json!({"disk":disks,"folders":folders.join(", "),"open":open,"unread":unread})))
}

#[test]
fn a_missing_mirror_side_is_repaired_before_the_check() {
    let mut v = json!({"recordState":"enrolled","inventory":{"fastMirrorStatus":[
        {"nextAction":"replace-side","missingSide":"hdd","rebuildInPlace":false}
    ]}});
    v["repair"] = after_failed_save(&v["inventory"]);
    assert_eq!(v["repair"]["checkAfterMirror"], true);
    let hint = guidance(&v);
    assert_eq!(hint["action"], "inspect");
    assert!(
        hint["prerequisite"]
            .as_str()
            .unwrap()
            .contains("Fast mirror")
    );
    v["inventory"]["fastMirrorStatus"][0]["rebuildInPlace"] = json!(true);
    assert_eq!(after_failed_save(&v["inventory"])["action"], "scrub");
    v["inventory"]["fastMirrorStatus"][0] = json!({"mounted":true,"degraded":false});
    v["repair"] = after_failed_save(&v["inventory"]);
    assert_eq!(guidance(&v)["action"], "scrub");
}

#[test]
fn a_paused_change_names_the_disk_that_stopped() {
    let ask = |prepared: bool, stopped: Value| {
        reshape_guidance(&json!({"change":"Grow","folders":["films"],"failed":true,
            "prepared":prepared,"canCancel":!prepared,"stopped":stopped,"behind":[]}))
    };
    let (_, reason, text, _) = ask(false, json!(["X (1)"]));
    assert_eq!(reason, "X (1) stopped working.");
    assert!(text.contains("take out only this disk") && text.contains("cancel"));
    assert!(ask(true, json!(["X (1)"])).2.contains("then goes on"));
    // Without two disks the change can't go on either.
    assert!(!ask(false, json!(["X (1)", "Y (2)"])).2.contains("take out"));
}

pub(super) fn disk_name(m: &super::Member) -> String {
    format!("{} ({})", m.disk.model.trim(), m.disk.serial)
}

/// A disk that stopped working stays in until a paused change is over, so the
/// owner has to hear about it there. `removable` if the change can go on without
/// it as well.
fn name_stopped(recovery: &mut Value, names: &[String], removable: bool) {
    let first = match recovery["action"].as_str() {
        Some("resume" | "resume-cache-replace" | "resume-reshape") => "Finish",
        Some("cancel") => "Cancel",
        _ => return,
    };
    let (this, it) = match names.len() {
        0 => return,
        1 => ("this disk", "it"),
        _ => ("these disks", "them"),
    };
    let or = if removable {
        format!(
            " If that doesn't work, shut the server down, take out only {this} and start again."
        )
    } else {
        String::new()
    };
    if recovery["action"] == "resume" && recovery["movePaused"] == true {
        recovery["reason"] = json!(format!(
            "The disk move paused. {} stopped working.",
            names.join(", ")
        ));
        return;
    }
    recovery["reason"] = json!(format!("{} stopped working.", names.join(", ")));
    recovery["prerequisite"] = json!(format!(
        "{first} the interrupted change first, with {it} still connected. The pool then goes on without {it}.{or}"
    ));
}

fn paused_move(recovery: &mut Value, read_only: &[&str]) {
    recovery["movePaused"] = json!(true);
    if !read_only.is_empty() {
        let next = recovery["prerequisite"].as_str().unwrap_or_default();
        recovery["prerequisite"] = json!(format!(
            "You can read files in {} but cannot save there. {next}",
            read_only.join(", ")
        ));
    }
}

#[test]
fn a_disk_that_is_being_filled_keeps_only_its_own_pool_busy() {
    let running = |kind: &str, pool: &str| {
        let plan = json!({"params":{"pool":pool}});
        crate::operation::Store::preview("id", kind, "anna", plan, 0).is_preparing_disks()
    };
    let lease = super::acquire_pool_lease("filled-a", super::REPLACING).unwrap();
    for kind in ["smart-pool-disk-replace", "smart-pool-disk-rejoin"] {
        assert!(running(kind, "filled-a") && !running(kind, "filled-b"));
    }
    drop(lease);
    assert!(!running("smart-pool-disk-rejoin", "filled-a"));

    let before = json!({"pools":[{"pool":"filled-a","inventory":{"name":"media"},
        "space":{"sizeBytes":9}}]});
    let mut now = json!({"pools":[{"pool":"filled-a","job":null,"recordState":"enrolled",
        "space":{"sizeBytes":0},"rebuild":{"stage":COPY}}, {"pool":"filled-b"}]});
    keep_inventory(&mut now, &before);
    assert_eq!(now["pools"][0]["inventory"]["name"], "media");
    assert_eq!(now["pools"][0]["space"]["sizeBytes"], 9);
    assert!(now["pools"][1]["inventory"].is_null());
    assert_eq!(guidance(&now["pools"][0])["action"], "changing");
}

#[test]
fn a_paused_move_keeps_the_read_only_folders_visible_when_a_disk_stops() {
    let mut r = guidance(&json!({"nextAction":"resume","recordState":"fenced",
        "job":{"kind":"smart-pool-disk-replace"}}));
    paused_move(&mut r, &["movies", "photos"]);
    name_stopped(&mut r, &["Disk A".into()], false);
    assert_eq!(r["movePaused"], true);
    assert!(r["reason"].as_str().unwrap().contains("Disk A"));
    let text = r["prerequisite"].as_str().unwrap();
    assert!(text.contains("movies, photos") && text.contains("move must finish"));
}

fn tell_stopped(s: &Store, id: &str, recovery: &mut Value) -> Result<()> {
    let mut stopped = super::absence::stopped_meanwhile(&s.journal, id)?;
    // The change of its own set names it already.
    if let Some(job) = super::parity::reshape::pending_job(&s.journal, id)?
        && !super::parity::reshape::live::active(&job)
    {
        stopped.retain(|disk| !job.uses(disk));
    }
    if stopped.is_empty() {
        return Ok(());
    }
    let job = s.pending_job(id)?;
    let removable = job.is_some_and(|job| job.outlives(stopped.iter().map(String::as_str)));
    let head = s.history(id)?.head;
    let disks = head.iter().flat_map(|head| &head.required);
    let disks = disks.filter(|m| stopped.contains(&m.records_guid));
    let names: Vec<_> = disks.map(disk_name).collect();
    name_stopped(recovery, &names, removable);
    Ok(())
}

fn guidance(v: &Value) -> Value {
    let state = v["recordState"].as_str().unwrap_or("unknown");
    if state == NOT_ANSWERING {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":null,"lifecycle":state,"action":"inspect",
            "reason":"The disks of this pool don't answer right now.",
            "prerequisite":"This can take a moment while they start. If it lasts, check their cables and power.",
            "effect":"The pool can be changed again once they answer. Other pools work as usual."});
    }
    if state == OPENING {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":null,"lifecycle":state,"action":"inspect",
            "reason":"This pool is getting ready.",
            "prerequisite":"This can take a few minutes after a power cut or a restart.",
            "effect":"The pool can be changed again after that. Other pools work as usual."});
    }
    if let Some(reason) = v["unplug"].as_str() {
        return json!({"pool":v["pool"],"revision":null,"job":null,"lifecycle":state,"action":"inspect","reason":reason,
            "prerequisite":"Start the server again with that disk disconnected.",
            "effect":"The server can continue if the remaining pool disks are connected."});
    }
    if v["disconnectedDisks"].is_array() {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":null,"lifecycle":state,"action":"inspect",
            "reason":"None of this pool's disks is connected.",
            "prerequisite":"Reconnect this pool's original disks, then choose Check again. Leave the disks as they are.",
            "effect":"The pool stays closed while its disks are disconnected."});
    }
    if v["reshape"].is_object() {
        let (action, reason, prerequisite, effect) = reshape_guidance(&v["reshape"]);
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":action,"reason":reason,"prerequisite":prerequisite,"effect":effect});
    }
    if let Some(disk) = v["leaving"]["name"].as_str() {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"changing",
            "reason":format!("The pool is going on without {disk}."),
            "prerequisite":"The server saves once more to the other disks first and then goes on by itself. This can take a few minutes while the disk doesn't answer. Leave it connected until then. Other pools work as usual.",
            "effect":"The server goes on by itself."});
    }
    if v["rebuild"].is_object() {
        let (action, reason, prerequisite, effect) = rebuild_guidance(&v["rebuild"]);
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":action,"reason":reason,"prerequisite":prerequisite,"effect":effect});
    }
    let change = &v["inventory"]["deviceChange"];
    // Only the owner can give up a disk that the change waits for.
    if change.is_object() && !(change["problem"] == "disk" && v["decision"]["review"].is_object()) {
        let (reason, prerequisite) = super::disk_move::guidance(change);
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"changing","reason":reason,"prerequisite":prerequisite,"effect":"The server goes on by itself."});
    }
    let explicit = v["nextAction"]
        .as_str()
        .or(v["provision"]["action"].as_str())
        .or(v["repair"]["action"].as_str());
    let action = explicit.unwrap_or_else(|| {
        if v["decision"]["review"].is_object()
            && (state != "needsReplay" || v["decision"]["resumeCreation"] == true)
        {
            "adjudicate"
        } else if state == "enrolled" && v["inventory"]["health"] == "ok"
            || state == "destroyed" && v["job"].is_null()
        {
            "none"
        } else {
            "inspect"
        }
    });
    let action = if action == "adjudicate" && !v["decision"]["review"].is_object() {
        "inspect"
    } else {
        action
    };
    let checking = v["inventory"]["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["editingHold"] == "checking")
        .filter_map(|f| f["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let cut_off = v["inventory"]["paritySetStatus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|set| set["cutOff"] == true)
        .flat_map(|set| set["folders"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if matches!(action, "none" | "inspect" | "scrub")
        && state == "enrolled"
        && !cut_off.is_empty()
        && v["job"].is_null()
        && (v["repair"].is_null() || action == "scrub")
    {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"inspect",
            "reason":format!("Too many disks were gone at once, and the last save to {cut_off} stopped halfway."),
            "prerequisite":"Nothing can be saved there, and some or all of its files can't be opened. Files saved earlier are still on the disks. A later update will be able to open it. Keep all disks connected and don't erase any of them.",
            "effect":"The disks stay as they are until then."});
    }
    if action == "none"
        && state == "enrolled"
        && v["job"].is_null()
        && let Some(set) = v["inventory"]["paritySetStatus"]
            .as_array()
            .and_then(|sets| {
                sets.iter().find(|s| {
                    s["nextAction"] == "complete-parity-scrub"
                        && s["mounted"] == true
                        && s["shortRecovery"] != true
                })
            })
    {
        let running = set["paused"] == "checking" || !checking.is_empty();
        let (action, reason, next) = if running {
            (
                "changing",
                "The server is checking the parity folders.",
                "You can open files while the check runs.",
            )
        } else {
            (
                "scrub",
                "A parity folder needs a disk check before you can save.",
                "Check the folder again.",
            )
        };
        return json!({"pool":v["pool"],"revision":v["revision"],"job":null,"lifecycle":state,"action":action,
            "reason":reason,"prerequisite":next,"effect":"Saving resumes after the check passes."});
    }
    // Everything else in the pool can still be changed, so this stays "none".
    if action == "none"
        && state == "enrolled"
        && v["job"].is_null()
        && let Some(m) = v["inventory"]["fastMirrorStatus"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["nextAction"] == "replace-side" && m["writable"] == false)
        && let Some(side) = m["missingSide"].as_str()
    {
        let side = side.to_uppercase();
        let next = if m["restartFirst"] == true {
            format!("Restart the server first. Then replace the {side} side on the Storage page.")
        } else {
            format!("Replace the {side} side on the Storage page.")
        };
        return json!({"pool":v["pool"],"revision":v["revision"],"job":null,"lifecycle":state,"action":action,
            "reason":format!("A Fast mirror runs without its {side} side, so nothing new can be saved there."),
            "prerequisite":next,
            "effect":"Saving is possible again when all files are on the new disk."});
    }
    if action == "inspect"
        && state == "enrolled"
        && !checking.is_empty()
        && v["decision"]["waiting"]["for"] != "copy"
        && v["job"].is_null()
        && v["repair"]["action"].is_null()
    {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"changing",
            "reason":format!("The server is checking the disks of {checking}."),
            "prerequisite":"You don't need to do anything. Saving works again once the check finds nothing wrong. Until then, the newest files can look missing or older.",
            "effect":"The server goes on by itself."});
    }
    let waiting = &v["decision"]["waiting"];
    let waiting_folders = waiting["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if waiting["for"] == "copy" {
        let (from, to) = if waiting["from"] == "hdd" {
            ("hard disk", "SSD")
        } else {
            ("SSD", "hard disk")
        };
        let (action, reason, prerequisite, effect) = match waiting["state"].as_str() {
            Some("runs") => (
                "changing",
                match waiting["percent"].as_u64() {
                    Some(p) => format!("The files of {waiting_folders} are being copied from the {from} to the {to} ({p}%)."),
                    None => format!("The files of {waiting_folders} are being copied from the {from} to the {to}."),
                },
                "This can take hours. Keep all disks connected until it is done. Until then, nothing can be saved in the closed folders of this pool.".to_owned(),
                "The server goes on by itself, also after a restart.".to_owned(),
            ),
            Some("failed") => (
                "inspect",
                format!("The files of {waiting_folders} could not be copied from the {from} to the {to}."),
                format!("They are still on the {from}. The closed folders of this pool stay closed. Don't erase any of its disks."),
                "Check the cables and power of the disks. The server tries again after a restart.".to_owned(),
            ),
            Some("damaged") => (
                "inspect",
                format!("The files of {waiting_folders} can't be copied from the {from} to the {to}. Parts of the {from} failed earlier, so some files on it may be damaged."),
                format!("They are still on the {from}. The closed folders of this pool stay closed. Don't erase any of its disks."),
                "The copy was not started, and nothing on the disks was changed.".to_owned(),
            ),
            _ => (
                if v["decision"]["review"].is_object() { "adjudicate" } else { "inspect" },
                format!("The newest files of {waiting_folders} are only on a {from} that was disconnected from this pool."),
                format!("They have to be copied to the {to} before the pool can be used again. This can take hours. Keep all disks connected until it is done."),
                format!("The older files of {waiting_folders} on the {to} are given up. If the {from} fails during the copy, the files of {waiting_folders} are lost."),
            ),
        };
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":action,
            "reason":reason,"prerequisite":prerequisite,"effect":effect});
    }
    if action == "adjudicate" && waiting["comparing"] == true && v["job"].is_null() {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"changing",
            "reason":format!("The server is checking the disks of {waiting_folders}."),
            "prerequisite":"You don't need to do anything. Saving works again once the check finds nothing wrong.",
            "effect":"The server goes on by itself."});
    }
    if action == "inspect" && state == "enrolled" && v["inventory"]["opening"] == true {
        return json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":"changing",
            "reason":"The pool is being opened. A program on this server still uses its files.",
            "prerequisite":"The server tries again by itself.",
            "effect":"The server goes on by itself."});
    }
    let absent = v["job"]["absent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let back = &v["job"]["goBack"];
    let name = |disk: &Value| {
        let part = |i: usize| disk[i].as_str().unwrap_or_default().trim().to_owned();
        format!("{} ({})", part(0), part(1))
    };
    let (old, new) = (name(&back["old"]), name(&back["new"]));
    let new_gone = format!("The new disk {new} went missing before the files were moved to it.");
    let to_old = format!(
        "Reconnect it to go on with the replacement, or go back to the old disk {old}. All saved files are on the disks that are still connected."
    );
    let new_needed = format!(
        "Reconnect it to go on. The server can't prove that the old disk {old} still has every file, so it can't open the pool without the new disk."
    );
    let reconnect = format!("Plug the missing disk back in ({absent}) to resume the move.");
    let replace_later = format!(
        "{reconnect} If it cannot come back, review the disks to continue without it, then choose Replace."
    );
    let missing =
        |what: &str| format!("A disk of this pool is missing. It {what} {waiting_folders}.");
    let absent_disks = v["decision"]["expected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["state"] == "missing")
        .count();
    let (disks, they, unplugged, them, comes) = match absent_disks {
        0 | 1 => ("A disk of this pool is", "It", "disk is", "it", "it comes"),
        _ => (
            "Disks of this pool are",
            "They",
            "disks are",
            "them",
            "they come",
        ),
    };
    let only_copy =
        format!("{disks} missing. {they} may have the only copy of files in {waiting_folders}.");
    let connect_first = format!("If the {unplugged} only unplugged, connect {them} again first.");
    let stay_closed = format!(
        "Until you decide, other folders that use {them} can only be opened. If you continue without {them}, these folders stay closed, even if {comes} back. If only their SSD cache is missing, you can then try to open them here without the newest files."
    );
    let older = missing("may have newer files of");
    let one_ssd = format!(
        "One of the two SSDs of the cache of {waiting_folders} is missing. The server can't tell whether the other one has the newest files."
    );
    let several =
        format!("Disks of this pool came back with different files of {waiting_folders}.");
    let cut_off = missing("may be needed to repair");
    let decision = &v["decision"];
    let named = |m: &Value| {
        let disk = &m["expected"]["disk"];
        let text = |key: &str| disk[key].as_str().unwrap_or_default().trim();
        format!("{} ({})", text("model"), text("serial"))
    };
    let expected = decision["expected"].as_array().into_iter().flatten();
    let (needed, others): (Vec<_>, Vec<_>) = expected.partition(|m| {
        let guid = m["expected"]["records_guid"].as_str().unwrap_or_default();
        decision["needed"][guid].is_array()
    });
    let keep = needed
        .iter()
        .map(|m| {
            let guid = m["expected"]["records_guid"].as_str().unwrap_or_default();
            let folders: Vec<_> = decision["needed"][guid]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            format!(
                "Don't erase {}. It has the only copy of {}.",
                named(m),
                folders.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let behind: Vec<_> = decision["expected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["state"] == "returned")
        .map(named)
        .collect();
    let (one, them) = match behind.len() {
        1 => ("its part of", "disk"),
        _ => ("their parts of", "disks"),
    };
    let stopped = v["stopped"].as_array().is_some_and(|s| !s.is_empty());
    let stopped_working = format!("{} stopped working.", behind.join(", "));
    let gave_up = format!(
        "{} stopped working, so the pool goes on without it.",
        v["repair"]["stopped"].as_str().unwrap_or_default()
    );
    let too_many = v["givenUp"].as_array().into_iter().flatten();
    let too_many: Vec<_> = too_many
        .map(|f| {
            let text = |i: usize| f[i].as_str().unwrap_or_default();
            format!(
                "{} can't be opened any more, because more of its disks are gone than it can do without: {}.",
                text(0),
                text(1)
            )
        })
        .collect();
    let too_many = too_many.join(" ");
    let only = &v["repair"]["onlyReadable"];
    let only_part = |key: &str| only[key].as_str().unwrap_or_default();
    let only_reason = format!(
        "{} didn't save everything, and nothing else has the files of {}. {}{}",
        only_part("disk"),
        only_part("folders"),
        if only["open"] == true {
            "They can only be opened and copied for now, because of this disk. The newest files can be missing or older."
        } else {
            "They can't be opened at the moment. The server tries again by itself."
        },
        match only["unread"].as_u64() {
            None | Some(0) => String::new(),
            Some(1) => " One file or folder in them can't be read.".to_owned(),
            Some(n) => format!(" {n} files or folders in them can't be read."),
        }
    );
    let only_copy_gone = match v["repair"]["folders"].as_str() {
        Some(folders) if !folders.is_empty() => format!(
            "{} is gone, and it had the only copy of {folders}.",
            v["repair"]["disk"].as_str().unwrap_or("A disk")
        ),
        _ => "Folders without a second copy were on a disk that is gone.".to_owned(),
    };
    let missing_disk = format!(
        "{} is missing.",
        v["repair"]["disk"].as_str().unwrap_or("A disk")
    );
    let new_disk_lost = format!(
        "{missing_disk} The new disk, {}, disconnected before it could take over, so the pool goes on without it.",
        v["repair"]["newDisk"].as_str().unwrap_or_default()
    );
    let stopped_early = format!(
        "{} stopped before the other disks, so {one} {waiting_folders} may be out of date.",
        behind.join(", ")
    );
    let only_on_it = format!(
        "{} stopped before the other disks, but it has the only copy of {waiting_folders}.",
        behind.join(", ")
    );
    let copy_first =
        format!("You can still open {waiting_folders}. Copy those files somewhere else first.");
    let given_up = format!(
        "If you continue without the {them}, the files in {waiting_folders} are lost. The closed folders open again."
    );
    let affected = decision["affected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| !waiting["folders"].as_array().is_some_and(|w| w.contains(f)))
        .filter_map(Value::as_str);
    let (closing, complete): (Vec<_>, Vec<_>) = affected.partition(|name| {
        let mut folders = decision["folders"].as_array().into_iter().flatten();
        folders.any(|f| f["name"] == *name && f["layout"] == "fastMirror")
    });
    let sets = v["inventory"]["paritySetStatus"].as_array();
    let open = sets.into_iter().flatten().filter(|s| s["mounted"] == true);
    let open: Vec<_> = open
        .flat_map(|s| s["folders"].as_array().into_iter().flatten())
        .collect();
    let held = waiting["folders"].as_array();
    let can_open = if held.is_some_and(|w| w.iter().all(|f| open.contains(&f))) {
        format!("You can still open and copy the files in {waiting_folders}. ")
    } else {
        String::new()
    };
    let review_first = format!(
        "{can_open}Review which disks to keep. Recent saves may be missing and some files may be damaged. Don't erase any disk."
    );
    let reconnect_first = format!(
        "{can_open}Reconnect the disk if you can. Files being saved when the server stopped may be missing or damaged."
    );
    let mut leave_out = if waiting["for"] == "cutOff" {
        format!(
            "If you continue without the older {them}, these folders can only be read until the repair finishes. Keep the older {them} in case you need to recover files. After checking your files, reuse a disk only if Add disk offers it. Adding it back erases it. You can also use another disk."
        )
    } else {
        format!(
            "Continue without the older {them}. After that you can erase and add back what was left out. Nothing is erased before that."
        )
    };
    if !complete.is_empty() {
        leave_out += &format!(
            " These folders also lose their copy on the older {them}: {}.",
            complete.join(", ")
        );
    }
    if !closing.is_empty() {
        leave_out += &format!(
            " These folders may stay closed until you open their other copy on this page: {}.",
            closing.join(", ")
        );
    }
    let usable_again = (others.iter())
        .find(|m| m["expected"]["records_guid"] == decision["usableAgain"])
        .map(|m| named(m))
        .unwrap_or_default();
    let missed_saves = format!("{usable_again} is back, but it missed saves.");
    let listed = |v: &Value| {
        let names = v.as_array().into_iter().flatten();
        let names: Vec<_> = names.filter_map(Value::as_str).collect();
        names.join(", ")
    };
    let mut use_again = "Nothing is erased on the other disks.".to_owned();
    let refilled = listed(&decision["again"]);
    if !refilled.is_empty() {
        use_again += &format!(
            " The part of this disk is made again from the others for these folders, and they stay closed until that is done: {refilled}."
        );
    }
    if waiting["for"] == "cutOff" {
        use_again += " Before that, the server reads every file on the other disks. If one is damaged, it stops and names it, and this disk stays as it is.";
    }
    use_again += " Saving goes on in the other folders. If a Fast mirror uses this disk, rebuild its older side on this page afterwards.";
    let newest_missing = decision["verified"].as_array().is_some_and(Vec::is_empty)
        && decision["retired"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
        && decision["expected"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["state"] == "missing");
    let expected = v["decision"]["expected"].as_array().into_iter().flatten();
    let (reason, prerequisite, effect) = match action {
        "resume-cache-replace" => (
            "Cache SSD replacement stopped.",
            "Keep both SSDs connected and unlock encrypted members.",
            "Verify the recorded cache and finish the replacement. The old disk remains in the pool.",
        ),
        "adjudicate" if v["decision"]["review"]["requiresOffline"] == false => {
            let back = v["returned"]
                .as_object()
                .into_iter()
                .flat_map(|r| r.values());
            let away = decision["expected"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m["state"] == "missing");
            let current = |m: &&Value| m["state"] == "current";
            if v["reopens"].is_string() {
                (
                    "All disks of this pool are connected again.",
                    match v["reopens"].as_str() {
                        Some("unlock") => "Unlock the pool with its recovery key to open it.",
                        Some("restart") => {
                            "The pool couldn't be opened yet. Try again. If that doesn't help, restart the server."
                        }
                        _ => "The server checks them and opens the pool by itself.",
                    },
                    "Nothing is erased.",
                )
            } else if !needed.iter().all(current) {
                (
                    "A disk of this pool is connected, but the server can't read it properly.",
                    keep.as_str(),
                    "Check its cable and power. If the disk is broken, disconnect it first and then continue without it. The files that are only on it are then lost.",
                )
            } else if !needed.is_empty() && others.iter().all(current) {
                let compared = needed.iter().any(|m| {
                    let guid = m["expected"]["records_guid"].as_str().unwrap_or_default();
                    !v["returned"][guid].is_null()
                });
                (
                    if back.clone().any(|why| why == "unreliable") {
                        "A disk of this pool keeps disconnecting."
                    } else if compared {
                        "A disk of this pool is back, but other folders may have newer files on the other disks."
                    } else {
                        "A disk of this pool is connected, but it couldn't be taken back yet."
                    },
                    keep.as_str(),
                    "If you continue, all connected disks stay in the pool. Nothing is erased.",
                )
            } else if waiting["for"] == "onlyCopy" && !away && !behind.is_empty() {
                (only_on_it.as_str(), copy_first.as_str(), given_up.as_str())
            } else if decision["apart"] == true && !away {
                (
                    several.as_str(),
                    "They disconnected one after the other. The server knows which ones were connected last and can bring those back together.",
                    "The disk that disconnected first is not changed. Nobody can save until the server has read every file on the others. The last few seconds of saves before the first disk disconnected can be missing.",
                )
            } else if !usable_again.is_empty() && others.iter().all(current) {
                (
                    missed_saves.as_str(),
                    "The server will bring this disk up to date using the newer copies on the other disks.",
                    use_again.as_str(),
                )
            } else if waiting["for"] == "older" && !away {
                (
                    several.as_str(),
                    "The server can't tell which disk has the newest files.",
                    "If you continue, one of these disks is left out. The newest files may be lost, and the folders may stay closed.",
                )
            } else if waiting["for"] == "older" {
                (
                    older.as_str(),
                    "Check its cable and power first. Once it is back, the newest files are used by themselves.",
                    "If you continue without it, you go on with the older files. If the server can't open them without it, it says so and changes nothing. Until then, nothing on the disks is changed.",
                )
            } else if waiting["for"] == "cutOff" && !away && !behind.is_empty() {
                (
                    stopped_early.as_str(),
                    review_first.as_str(),
                    leave_out.as_str(),
                )
            } else if waiting["for"] == "cutOff" {
                (
                    cut_off.as_str(),
                    reconnect_first.as_str(),
                    "Continue without it only if the disk is broken. These folders can then only be read until a new disk is in and the repair has finished, so connect the new disk first. Some files may be damaged, also older ones. The repair names them.",
                )
            } else if waiting["for"] == "unfinished" && !behind.is_empty() && !away && stopped {
                (
                    stopped_working.as_str(),
                    "Another repair or check has to finish first. Then the pool goes on without this disk by itself.",
                    "Or continue without it now. It is then never used again as it is.",
                )
            } else if !behind.is_empty() && !away && stopped {
                (
                    stopped_working.as_str(),
                    "The pool goes on without it by itself in a moment. Then replace it.",
                    "Continue without it now. It is then never used again as it is.",
                )
            } else if back.clone().any(|why| why == "unreliable") {
                (
                    "A disk of this pool keeps disconnecting.",
                    "Check its cable and power. If it stays connected for an hour, it is used again by itself.",
                    "Or continue without it. It is then never used again as it is.",
                )
            } else if back.clone().any(|why| why == "locked") {
                (
                    "A disk of this pool is back, but it is still locked.",
                    "Unlock the pool with its recovery key. If the disk's files are still the same, it is used again by itself.",
                    "Or continue without it. It is then never used again as it is.",
                )
            } else if back.clone().any(|why| why == "different") {
                (
                    "A disk of this pool is back, but its files may be older than those on the other disks, so it is not used.",
                    "Continue without it.",
                    "After that you can erase it and add it back. Nothing is erased before that.",
                )
            } else if waiting["for"] == "onlyCopy" {
                (
                    only_copy.as_str(),
                    connect_first.as_str(),
                    stay_closed.as_str(),
                )
            } else if waiting["for"] == "spare" {
                (
                    "An unused disk is missing. You can still save files.",
                    "Before creating a folder or adding space, reconnect the disk or choose Continue without the disk.",
                    "The disk leaves the pool. No folder needs to be rebuilt.",
                )
            } else if waiting["for"] == "return" && !away {
                (
                    "The connected disk hasn't been verified. Its folders are read-only.",
                    "Check that the original disk is connected and readable. If it can't be used, choose Replace disk.",
                    "Confirm to leave this disk out permanently. Then add the new disk and repair the folders.",
                )
            } else if waiting["for"] == "return" {
                (
                    "The folders on the missing disk are read-only.",
                    "Pool changes are paused until the disk is back. Plug it back in for automatic repair or choose Replace disk.",
                    "Confirm to leave the missing disk out permanently. Then add the new disk and repair the folders.",
                )
            } else if waiting["held"] == true {
                (
                    "A disk of this pool is missing.",
                    "Reconnect it if you can. A program on the server still has a file open here. The pool goes on without this disk once the file is closed. Other folders that use the disk wait for that too.",
                    "Continue without it now. It is then never used again as it is.",
                )
            } else if waiting["for"] == "pause" {
                (
                    "A disk of this pool is missing.",
                    "Reconnect it if you can. Otherwise the pool goes on without it by itself in a few minutes.",
                    "Continue without it now. It is then never used again as it is.",
                )
            } else {
                (
                    "A disk of this pool is missing.",
                    "Reconnect it if you can. If its files are still the same, it is used again by itself.",
                    "Or continue without it. It is then never used again as it is.",
                )
            }
        }
        "resume" if v["job"]["returning"] == true => (
            "Going back to the old disk isn't finished.",
            "Resume to open the folders again.",
            "All files are checked. Nothing is erased.",
        ),
        "adjudicate" if back.is_object() => (
            new_gone.as_str(),
            to_old.as_str(),
            "If you go back, the new disk is not used any more. If it comes back, you can only erase it and add it again.",
        ),
        "inspect" if waiting["for"] == "unclear" => (
            several.as_str(),
            "The server can't tell which disks have the newest files. Keep the original disks connected and contact support before changing the pool.",
            "Nothing on the disks is changed until then. Don't erase any disk of this pool.",
        ),
        "inspect" if waiting["for"] == "oneSsd" => (
            one_ssd.as_str(),
            "Connect it again. If that isn't possible, keep both SSDs and wait for an update that can go on with the other one.",
            "Nothing on the disks is changed until then.",
        ),
        "inspect" if back.is_object() && state != "locked" => (
            new_gone.as_str(),
            new_needed.as_str(),
            "The files on the other disks are not gone. Don't erase or reuse any disk of this pool.",
        ),
        "adjudicate" if !absent.is_empty() => (
            "A disk went missing during a disk change.",
            replace_later.as_str(),
            "Continuing without the disk leaves it out of the pool.",
        ),
        "adjudicate" if absent_disks > 0 => (
            "A disk of this pool is missing.",
            "Reconnect it if you can.",
            "Or continue without it. The pool then leaves that disk out.",
        ),
        "adjudicate" => (
            "A disk of this pool was disconnected.",
            "Review the disks to open the pool again.",
            "Nothing is erased. Disks that aren't used any more are left out.",
        ),
        "destroy" => (
            "No protection levels remain.",
            "Review the remaining disks.",
            "Erase and release the empty pool so the disks can be reused.",
        ),
        "cancel" if v["job"]["kind"] == "smart-pool-destroy" => (
            "Deleting this pool stopped before anything was erased.",
            "Cancel it to use the pool again.",
            "All files are kept. You can delete the pool again afterwards.",
        ),
        "resume" if state == "destroyed" => (
            "Erasure is incomplete.",
            "Keep the disks connected. A disk that no longer works can be unplugged and is then left out.",
            "Finish outstanding erasures. This cannot be undone.",
        ),
        "resume"
            if matches!(
                v["job"]["kind"].as_str(),
                Some(
                    "smart-pool-disk-remove" | "smart-pool-disk-replace" | "smart-pool-disk-rejoin"
                )
            ) =>
        {
            (
                "The disk move paused.",
                "Keep the disks connected. The move must finish before saving can resume. You may then need to review a disk.",
                "Resume starts the interrupted copy again from the beginning. Completed moves cannot be undone. Data may remain on a removed disk.",
            )
        }
        "resume" => (
            "An earlier change stopped.",
            "Keep the recorded disks connected.",
            "Continue the same job from its verified state.",
        ),
        "cancel" if v["job"]["kind"] == "smart-pool-disk-remove" => (
            "The source is still verified.",
            "Keep the source connected.",
            "Stop moving files. Completed moves stay in place.",
        ),
        "cancel" if v["job"]["kind"] == "smart-folder-preset-set" => (
            "Moving a folder stopped before it was finished.",
            "Keep the disks of this pool connected.",
            "The folder stays where it was. Nothing in it was changed. You can move it again later.",
        ),
        "cancel" => (
            "A change stopped before commitment.",
            "Keep the existing members connected.",
            "Release the job. Partly prepared media may need a separate erase.",
        ),
        "discard-provision" => (
            "Formatting was interrupted.",
            "Check every original disk.",
            "Erase only the disks from this incomplete setup.",
        ),
        "abandon-provision" => (
            "Preparation stopped.",
            "Confirm the pool name.",
            "Release setup. Partially prepared disks need separate cleanup.",
        ),
        "finish-provision" => (
            "Setup stopped.",
            "Verify original members.",
            "Finish preparing the recorded allocation.",
        ),
        "finish-import" | "import" => (
            "Adoption stopped.",
            "Reconnect all original members.",
            "Complete adoption without restoring old grants.",
        ),
        "repairing" => (
            "The lost disk is being replaced.",
            "Everything else in this pool can be repaired after that.",
            "Saving is possible again when all files are on the new disk.",
        ),
        "discard-fast" if v["repair"]["unreadable"] == true => (
            "A part of this pool can't be read any more, because its disks are gone.",
            "The server's records show that nothing was stored there. Remove it to go on with the repair.",
            "Its old disks can't be used again without erasing them.",
        ),
        "discard-fast" if v["repair"]["empty"] == true => (
            "An empty part of this pool was on the missing disk.",
            "Remove it to go on with the repair.",
            "No folder and no file is affected.",
        ),
        "discard-fast" if v["repair"]["last"] == true => (
            only_copy_gone.as_str(),
            "Remove what was stored only there to go on. The pool is empty after that. Delete it then and create a new one.",
            "Its files are lost for good.",
        ),
        "discard-fast" => (
            only_copy_gone.as_str(),
            "Remove what was stored only there to go on. After that you can add another disk.",
            "Its files are lost for good. Other folders are not affected.",
        ),
        "add" if v["repair"]["stopped"].is_string() && v["repair"]["returned"].is_string() => (
            gave_up.as_str(),
            "Replace it with another disk. If only its cable or power was the problem, you can also use it again.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "replace"
            if v["repair"]["mirrorDone"].is_string() && v["repair"]["mayBeDamaged"] != true =>
        {
            (
                "The Fast mirror is repaired. The other folders on the missing disk aren't yet.",
                "Use the same new disk for them.",
                "Their files are rebuilt from the other disks. The Fast folders on the new disk stay as they are.",
            )
        }
        "add" | "replace" if v["repair"]["stopped"].is_string() => (
            gave_up.as_str(),
            "Replace it with another disk.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "add" | "replace" if v["repair"]["unreliable"] == true => (
            "A disk of this pool disconnected three times within an hour, so the pool goes on without it.",
            "Check its cable and power, or use another disk.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "add" if v["repair"]["returned"].is_string() => (
            "A disk of this pool is connected again, but the pool already went on without it. Its files may be out of date.",
            "In Add disk, choose the returned disk only if you no longer need its contents. Otherwise keep it and choose another empty disk.",
            "Adding the disk erases it. Follow the repair steps to rebuild copies from the other disks.",
        ),
        "add" | "replace" if v["repair"]["mayBeDamaged"] == true => (
            "A disk is missing, and power was lost while files were being saved.",
            "Nothing can be saved to the parity folders for now. Replace the disk to repair them.",
            "You will see which files are damaged before the new disk is filled.",
        ),
        "add" | "replace" if v["repair"]["newDisk"].is_string() => (
            new_disk_lost.as_str(),
            "Replace the missing disk with another disk. You can also connect the new disk again, erase it on the Storage page and use that.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "add" => (
            missing_disk.as_str(),
            "Replace it with another disk.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "scrub" if only.is_object() => (
            only_reason.as_str(),
            "Copy these files to another place first. Then shut the server down, take this disk out and start again. This page then asks whether to go on without it. If only a cable was loose, check the files instead.",
            "The check tries whether the disk saves again. These folders can't be opened at its start. Nothing is erased.",
        ),
        "scrub" => (
            "Saving to a folder failed, so nobody can change files there for now. Until the check is done, the newest files can look missing or older, and some files may not open.",
            "Check the files. If everything is fine, the folder can be edited again.",
            "The folder can't be opened at the start of the check. Nothing is erased.",
        ),
        "inspect" if v["repair"]["closed"] == true => (
            too_many.as_str(),
            "Its parts stay on the disks that are left, and nothing of it is erased. Keep the old disks if you may still need these files.",
            if v["repair"]["whole"] == true {
                "The other folders have all their disks. You can change them, make new ones and add a disk."
            } else {
                "Another folder isn't fully protected at the moment. You can still add a disk."
            },
        ),
        "inspect" if v["repair"].is_object() => (
            "Repair is paused.",
            v["repair"]["reason"]
                .as_str()
                .unwrap_or("Check the enrolled disks and volume groups at the console."),
            "Check again after correcting the problem.",
        ),
        "rejoin" => (
            "The disk was erased and is back in the pool.",
            "Rebuild its copies, so that its folders are protected again.",
            "The copies are made again on this disk. No files are deleted.",
        ),
        "replace" => (
            missing_disk.as_str(),
            "Replace it with another disk.",
            "Everything on the disk you choose is erased. Its files are then rebuilt from the other disks.",
        ),
        "none" => ("", "", ""),
        "inspect" if v["job"]["damaged"] == true => (
            "This repair can't continue. The power loss damaged the folder structure, and the newest saves are missing.",
            "Copy everything you can still open to another place.",
            "The folders stay read-only.",
        ),
        "inspect" if state == "locked" => (
            "This pool is locked.",
            "Unlock it with its recovery key to use its folders.",
            "Nothing is changed.",
        ),
        "inspect" if v["job"]["cacheBlocked"] == true => (
            "A cache disk is missing or the server can’t verify that all changes reached the folder.",
            reconnect.as_str(),
            "Keep the cache and all pool disks connected.",
        ),
        "inspect" if !absent.is_empty() => (
            "A disk went missing during a disk change.",
            reconnect.as_str(),
            "The pool waits for the disk. Don't erase or reuse any disk of this pool.",
        ),
        _ if v["newer"] == true => (
            "This pool was changed by a newer version of enzimOS Server.",
            "Install the update again.",
            "Nothing in the pool is changed until then.",
        ),
        _ if state == "needsReplay" => (
            "The server hasn't finished updating the pool records.",
            "Keep the original disks connected. Choose Check again after the server finishes checking them.",
            "Folders stay closed until the server can verify the pool.",
        ),
        "inspect" if newest_missing => (
            "The disk with the newest files is missing.",
            "Reconnect it. The disk that is connected has older files, so it is not used.",
            "Nothing is erased. The folders come back by themselves once the disk is there.",
        ),
        _ if expected.clone().any(|d| d["state"] == "ambiguous") => (
            "The server found disks it can't tell apart.",
            "Leave the disks as they are. Ask for help identifying the original disks before trying to open this pool.",
            "The pool stays closed until its disks can be verified.",
        ),
        _ if expected
            .clone()
            .any(|d| d["state"] == "conflict" || d["state"] == "stale") =>
        {
            (
                "The server couldn't verify the pool records on one or more disks.",
                "Keep the original disks connected and choose Check again. Leave the disks as they are.",
                "The pool stays closed until its disks can be verified.",
            )
        }
        _ if expected.clone().any(|d| d["state"] == "missing") => (
            "The server can't reach one or more disks in this pool.",
            "Check that the original disks are connected, then choose Check again. Leave them as they are.",
            "The pool stays closed until its disks can be verified.",
        ),
        _ => (
            "Access could not be verified.",
            "Make sure the original disks are connected, then choose Check again. Leave the disks as they are.",
            "If the pool stays closed, choose Check recovery for more help.",
        ),
    };
    let needed = &v["repair"]["needed"];
    let prerequisite = match (needed[0].as_u64(), needed[1].as_u64()) {
        (Some(lost), Some(n)) if n > 1 => {
            let each = if n == lost { ", one for each" } else { "" };
            format!("This pool has lost {lost} disks and needs {n} new ones{each}. {prerequisite}")
        }
        _ => prerequisite.to_owned(),
    };
    let mut prerequisite = prerequisite.to_owned();
    if action == "adjudicate" && !prerequisite.contains(&keep) {
        prerequisite = format!("{prerequisite} {keep}");
    }
    let next = &v["inventory"]["disksBehind"];
    let expected = v["decision"]["expected"].as_array();
    if state == "needsReplay" && action != "adjudicate" {
        let missing: Vec<_> = expected
            .into_iter()
            .flatten()
            .filter(|m| m["state"] == "missing")
            .filter_map(|m| serde_json::from_value(m["expected"].clone()).ok())
            .map(|m| disk_name(&m))
            .collect();
        if !missing.is_empty() {
            prerequisite = format!("Reconnect {} and restart the server.", missing.join(", "));
        }
    }
    let connected = expected.is_some_and(|m| m.iter().all(|m| m["state"] != "missing"));
    let asked_already = waiting["for"] == "onlyCopy" && connected;
    if matches!(action, "adjudicate" | "add" | "replace") && next.is_object() && !asked_already {
        let names = |key: &str| {
            let all = next[key].as_array().into_iter().flatten();
            all.filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
        };
        prerequisite += &format!(
            " {} stopped early too and has to be replaced after that, so you need to do this twice. You can open {} again once the first disk is replaced, and save there once both are.",
            names("disks"),
            names("closed")
        );
    }
    let again: Vec<&str> = (decision["again"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let mut effect = effect.to_owned();
    if action == "adjudicate" && !again.is_empty() {
        effect += &format!(
            " After that, a part of {} is rebuilt from the other disks. This can take hours, and the folder can't be opened meanwhile. Keep all disks connected until it is done.",
            again.join(", ")
        );
    }
    json!({"pool":v["pool"],"revision":v["revision"],"job":v["job"]["id"],"lifecycle":state,"action":action,"reason":reason,"prerequisite":prerequisite,"effect":effect})
}

/// Whole-disk size of the members at hand, and what the pool's data takes up.
fn pool_space(item: &Value) -> Value {
    let decision = &item["decision"];
    let members: Vec<&Value> = match item["inventory"]["members"].as_array() {
        Some(members) if !members.is_empty() => members.iter().collect(),
        _ => decision["expected"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| &m["expected"])
            .filter(|m| {
                decision["verified"]
                    .as_array()
                    .is_some_and(|v| v.contains(&m["records_guid"]))
            })
            .collect(),
    };
    let size: u64 = members
        .iter()
        .filter_map(|m| m["disk"]["sizeBytes"].as_u64())
        .sum();
    json!({"sizeBytes":(size > 0).then_some(size),"usedBytes":item["inventory"]["usedBytes"]})
}

#[test]
fn providers_only_exist_with_a_trusted_mount() {
    let store = StateFiles::system();
    let (r, q) = register(Registry::default(), Queries::default(), &store, None);
    assert!(r.names().is_empty() && q.names().is_empty());
    assert!(mount("not-a-path/256").is_err());
    let m = mount("10000000-0000-0000-0000-000000000001/256").unwrap();
    let (r, q) = register(r, q, &store, Some(m));
    assert!(r.get("smart-pool-create").is_some() && q.get("smart-pool-status").is_some());
    assert!(r.get("smart-unsafe-folder-create").is_some());
    assert!(r.get("smart-parity-folder-create").is_some());
    assert!(r.get("pool-create").is_none());
}

// A failed read or an offline kernel device can still have a device node.
fn device_path_missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn all_members_disconnected(required: &[super::Member], missing: impl Fn(&Path) -> bool) -> bool {
    !required.is_empty()
        && required.iter().all(|member| {
            missing(Path::new(&member.disk.by_id))
                && missing(Path::new(&format!(
                    "/dev/disk/by-partuuid/{}",
                    member.records_guid
                )))
                && missing(Path::new(&format!(
                    "/dev/disk/by-partuuid/{}",
                    member.data_guid
                )))
        })
}

pub(super) fn disconnected(member: &super::Member) -> bool {
    all_members_disconnected(std::slice::from_ref(member), device_path_missing)
}

/// The name of a pool without a look at its disks.
fn recorded_name(s: &Store, pool: &str) -> Option<String> {
    let valid_name = |name: &String| crate::storage::valid_name(name);
    s.known_name(pool).filter(valid_name).or_else(|| {
        let plan: Value = s.journal.single(&format!("pools/{pool}/provision")).ok()?;
        plan["request"]["name"]
            .as_str()
            .map(str::to_owned)
            .filter(valid_name)
    })
}

fn disconnected_pool(s: &Store, pool: &str, head: &super::store::Decision) -> Option<Value> {
    if !all_members_disconnected(&head.required, device_path_missing) {
        return None;
    }
    let name = recorded_name(s, pool);
    let disks: Vec<_> = head.required.iter().map(|member| &member.disk).collect();
    Some(json!({
        "pool":pool,"recordState":"needsDecision","revision":head.revision,
        "name":name,"disconnectedDisks":disks
    }))
}

#[test]
fn disconnected_status_requires_every_committed_disk_to_be_absent() {
    let member = |disk: &str, records: &str, data: &str| -> super::Member {
        serde_json::from_value(json!({
            "disk":{"id":disk,"byId":format!("/dev/disk/by-id/{disk}"),"model":"Disk","serial":disk,"sizeBytes":1 << 30},
            "records_guid":records,"data_guid":data,"pv_uuid":"","vg_uuid":""
        })).unwrap()
    };
    let required = [
        member("first", "first-record", "first-data"),
        member("second", "second-record", "second-data"),
    ];
    assert!(!all_members_disconnected(&[], |_| true));
    assert!(all_members_disconnected(&required, |_| true));
    assert!(!all_members_disconnected(&required, |path| !path.ends_with("second")));
    assert!(!all_members_disconnected(&required, |path| !path.ends_with("first-record")));

    let status = guidance(
        &json!({"pool":"p","recordState":"needsDecision","disconnectedDisks":[&required[0].disk]}),
    );
    assert_eq!(status["action"], "inspect");
    assert_eq!(
        status["prerequisite"],
        "Reconnect this pool's original disks, then choose Check again. Leave the disks as they are."
    );
}

/// What a pool's answer was based on, when it was read, and the answer.
type Answer = (Basis, std::time::Instant, Value, Option<Observation>);

// Only the status page may reuse the layout and chunk trees. Check the
// mounts, kernel health, space and pending jobs anew even on quiet disks.
#[derive(Clone)]
struct Observation {
    disks: Vec<super::quiet::Disk>,
    layout: Box<super::Layout>,
    trees: Trees,
}

fn observed(pool: &str, from: Basis) -> Option<Observation> {
    let answers = ANSWERS.lock().ok()?;
    let (then, _, _, Some(old)) = answers.get(pool)? else {
        return None;
    };
    if *then != from {
        return None;
    }
    let old = old.clone();
    drop(answers);
    (!super::pool_busy(pool) && super::quiet::disks(&old.layout.members)? == old.disks)
        .then_some(old)
}

type Basis = (u64, Option<std::time::SystemTime>);

fn basis() -> Basis {
    (super::journal::changes(), super::readiness::stamp())
}
static ANSWERS: std::sync::Mutex<BTreeMap<String, Answer>> = std::sync::Mutex::new(BTreeMap::new());

/// Open pages ask every few seconds. Until a record or share changes, only
/// figures such as free space can differ, and those may be a little old.
fn answered(pool: &str) -> Option<Value> {
    let answers = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    let leaving = super::failing::leaving(pool).is_some();
    answers
        .get(pool)
        .filter(|(then, at, value, _)| {
            !super::journal::writing()
                && value["leaving"].is_object() == leaving
                && value["inventory"]["members"]
                    .as_array()
                    .is_none_or(|members| {
                        members.iter().any(|member| {
                            member["disk"]["byId"]
                                .as_str()
                                .is_none_or(|path| !device_path_missing(Path::new(path)))
                        })
                    })
                && *then == basis()
                && at.elapsed() < std::time::Duration::from_secs(15)
        })
        .map(|(_, _, value, _)| value.clone())
}

/// How long one question waits for the disks of a pool. A later one waits only
/// for what is left of it, until the disks have answered.
const DISKS_ANSWER: std::time::Duration = std::time::Duration::from_secs(10);

const NOT_ANSWERING: &str = "notAnswering";
const OPENING: &str = "opening";

/// Since when the disks of a pool are being read, without the wait for the store.
static READING: std::sync::Mutex<BTreeMap<String, std::time::Instant>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Since when there is no fresh answer about a pool, whatever it waits for.
static UNREAD: std::sync::Mutex<BTreeMap<String, std::time::Instant>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Pools that were read since the start.
static READ: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

/// How long the first look at the disks may take. They are busy at the start.
const FIRST_LOOK: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a pool may be getting ready.
const GETS_READY: std::time::Duration = std::time::Duration::from_secs(600);

struct Reading<'a>(&'a str);

impl<'a> Reading<'a> {
    fn start(pool: &'a str) -> Self {
        let mut reading = READING.lock().unwrap_or_else(|e| e.into_inner());
        reading.insert(pool.to_owned(), std::time::Instant::now());
        Self(pool)
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut reading = READING.lock().unwrap_or_else(|e| e.into_inner());
        reading.remove(self.0);
    }
}

/// While other pools open, reading this one starts over and waits for the store
/// each time. Only a long read says something about its disks, or a wait
/// without end. `slow` if a disk already answered too slowly.
fn unread(pool: &str, slow: bool) -> &'static str {
    let longer = |all: &std::sync::Mutex<BTreeMap<String, std::time::Instant>>, than| {
        let all = all.lock().unwrap_or_else(|e| e.into_inner());
        all.get(pool).is_some_and(|since| since.elapsed() >= than)
    };
    let first = !(READ.lock().unwrap_or_else(|e| e.into_inner())).contains(pool);
    let stalled = if first {
        longer(&READING, FIRST_LOOK) || slow && longer(&UNREAD, FIRST_LOOK)
    } else {
        longer(&READING, DISKS_ANSWER / 2) || slow
    };
    if stalled || longer(&UNREAD, GETS_READY) {
        NOT_ANSWERING
    } else {
        OPENING
    }
}

/// What the page shows of a pool that couldn't be read in time: what it is made
/// of, as read last. Nothing can be changed with it, and how it is doing is unknown.
fn unknown(pool: &str, name: Option<String>, state: &str) -> Value {
    let last = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    let last = last.get(pool).map(|(_, _, value, _)| value);
    let mut row = json!({"pool":pool,"recordState":state,"name":name,"revision":null});
    if let Some(last) = last {
        for key in ["revision", "space"] {
            row[key] = last[key].clone();
        }
        let made_of = [
            "name",
            "members",
            "retired",
            "areas",
            "bindings",
            "folders",
            "paritySets",
            "fastMirrors",
            "cacheAttachments",
            "usedBytes",
        ];
        for key in made_of {
            row["inventory"][key] = last["inventory"][key].clone();
        }
    }
    row["recovery"] = guidance(&row);
    row
}

#[test]
fn only_a_long_read_says_that_disks_dont_answer() {
    let long_ago = |past| std::time::Instant::now() - past;
    let wait = |past| {
        UNREAD
            .lock()
            .unwrap()
            .insert("waits".into(), long_ago(past))
    };
    let read = |past| {
        READING
            .lock()
            .unwrap()
            .insert("waits".into(), long_ago(past))
    };
    let reading = Reading::start("waits");
    // The first look after a start may take longer, but not forever.
    wait(DISKS_ANSWER);
    read(DISKS_ANSWER);
    assert_eq!(unread("waits", true), OPENING);
    let row = unknown("waits", Some("media".into()), OPENING);
    assert_eq!(row["name"], "media");
    assert_eq!(row["recovery"]["reason"], "This pool is getting ready.");
    read(FIRST_LOOK);
    assert_eq!(unread("waits", false), NOT_ANSWERING);
    read(std::time::Duration::ZERO);
    wait(FIRST_LOOK);
    assert_eq!(unread("waits", false), OPENING);
    assert_eq!(unread("waits", true), NOT_ANSWERING);
    READ.lock().unwrap().insert("waits".into());
    assert_eq!(unread("waits", false), OPENING);
    read(DISKS_ANSWER);
    assert_eq!(unread("waits", false), NOT_ANSWERING);
    drop(reading);
    wait(GETS_READY);
    assert_eq!(unread("waits", false), NOT_ANSWERING);
}

struct Status(IntentMount, StateFiles);
impl Query for Status {
    fn name(&self) -> &'static str {
        "smart-pool-status"
    }
    fn run(&self, params: &Value) -> Result<Value> {
        let wait =
            std::time::Duration::from_secs(params["waitSeconds"].as_u64().unwrap_or(20).min(20));
        let left = std::cell::Cell::new(wait);
        // Let waiting writes go first between pools. All waits share one limit.
        let review = || {
            let start = std::time::Instant::now();
            let store = review_promptly(&self.0, left.get());
            left.set(left.get().saturating_sub(start.elapsed()));
            store
        };
        let s = review()?;
        let enrolled = s.enrolled_pools()?.into_iter();
        let enrolled: Vec<_> = enrolled.map(|id| (recorded_name(&s, &id), id)).collect();
        drop(s);
        let mut pools = Vec::new();
        for (name, id) in enrolled {
            if let Some(value) = answered(&id) {
                pools.push(value);
                continue;
            }
            UNREAD
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(id.clone())
                .or_insert_with(std::time::Instant::now);
            let (mount, state, pool) = (self.0.clone(), self.1.clone(), id.clone());
            let wait = left.get();
            let read = move || match answered(&pool) {
                Some(value) => Ok(value),
                None => read_pool(&mount, &state, &pool, wait),
            };
            let value = super::media::in_time(&format!("status {id}"), DISKS_ANSWER, read);
            // The others are shown as usual.
            pools.push(match value {
                None => unknown(&id, name, unread(&id, false)),
                Some(Err(e)) if super::parity::is_slow(&e) => unknown(&id, name, unread(&id, true)),
                Some(value) => value?,
            });
        }
        let host_budget = review()?.host_budget().ok();
        let protected = in_turn(&self.0, left.get(), Store::protected_disks)
            .and_then(std::convert::identity)
            .unwrap_or_else(|_| crate::storage::inventory::last_protected());
        Ok(
            json!({"version":2,"supported":true,"pools":pools,"protected":protected,"hostBudget":host_budget}),
        )
    }
}

fn review_promptly(mount: &IntentMount, wait: std::time::Duration) -> Result<Store> {
    let mut store = Store::review_within(mount.clone(), wait)?;
    store.journal.prompt = true;
    Ok(store)
}

/// Reads what all pools record about their disks. Only one of these reads runs
/// at a time, and a disk that doesn't answer makes the others busy.
pub(crate) fn in_turn<T: Send + 'static>(
    mount: &IntentMount,
    wait: std::time::Duration,
    read: impl Fn(&Store) -> T + Send + 'static,
) -> Result<T> {
    let mount = mount.clone();
    let read = move || review_promptly(&mount, wait)?.without_lock(wait, read);
    super::media::in_time("disks of all pools", wait.min(DISKS_ANSWER), read)
        .unwrap_or_else(|| Err(super::unavailable(super::BUSY)))
}

impl Store {
    /// Reads while others use the storage lock, which is held again afterwards.
    /// Nothing read counts if storage changed meanwhile. It is read again then,
    /// but never with the lock, because a disk can stop answering at any time.
    #[track_caller]
    pub(crate) fn without_lock<T>(
        &mut self,
        wait: std::time::Duration,
        read: impl Fn(&Store) -> T,
    ) -> Result<T> {
        for _ in 0..LOOKS {
            self.journal.look()?;
            let found = read(self);
            if self.journal.settle(wait)? {
                return Ok(found);
            }
        }
        Err(super::unavailable(super::BUSY))
    }
}

/// How often something is read while storage keeps changing.
const LOOKS: usize = 5;

fn read_pool(
    mount: &IntentMount,
    files: &StateFiles,
    id: &str,
    wait: std::time::Duration,
) -> Result<Value> {
    let mut s = review_promptly(mount, wait)?;
    let before = super::look::state();
    let read = s.without_lock(wait, |s| {
        let _reading = Reading::start(id);
        look_at(s, files, id)
    });
    if super::look::state() != before {
        // It may have been measured in the middle of the change.
        super::store::invalidate_free_extents(id);
    }
    let Seen {
        mut item,
        read_from,
        observation,
        probe,
        lost_layout,
        watch_return,
    } = read??;
    if !watch_return
        && item["recordState"] == "enrolled"
        && let (Some(probe), Some(checked)) = (probe, &observation)
        && basis() == read_from
    {
        super::readiness::account_probe(id, &checked.layout.members, &probe);
    }
    drop(s);
    let _reading = Reading::start(id);
    if let Some((copied, layout)) = lost_layout {
        item["lostFolders"] = json!(
            super::discard::removable(id, &layout, &copied, &mut item["inventory"])
                .unwrap_or_default()
        );
    }
    let mut recovery = item["recovery"].take();
    tell_given_up(&item, &mut recovery);
    item["recovery"] = recovery;
    let mut space = pool_space(&item);
    for key in ["protections", "fullest"] {
        space[key] = json!(item.as_object_mut().and_then(|item| item.remove(key)));
    }
    item["space"] = space;
    item["strayFiles"] = json!(super::activation::stray(id));
    if !watch_return && item["recordState"] == "enrolled" {
        ANSWERS.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_owned(),
            (
                read_from,
                std::time::Instant::now(),
                item.clone(),
                observation,
            ),
        );
    }
    READ.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_owned());
    UNREAD.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    Ok(item)
}

/// What was read about a pool, and what has to be done with it once it counts.
struct Seen {
    item: Value,
    read_from: Basis,
    observation: Option<Observation>,
    probe: Option<super::quiet::Probe>,
    lost_layout: Option<(BTreeSet<String>, Box<super::Layout>)>,
    watch_return: bool,
}

fn look_at(s: &Store, files: &StateFiles, id: &str) -> Result<Seen> {
    let read_from = basis();
    let mut observation = None;
    let mut probe = None;
    let mut lost_layout = None;
    let mut watch_return = false;
    let entry = (|| -> Result<Value> {
        let h = s.history(id)?;
        // Reconnecting a foreign disk changes no local records.
        watch_return = h.has_excluded();
        if let Err(e) = h.check_excluded() {
            return Ok(json!({"pool":id,"recordState":"needsDecision","unplug":e.1}));
        }
        if !h.destroyed
            && let Some(head) = &h.head
            && let Some(disconnected) = disconnected_pool(s, id, head)
        {
            return Ok(disconnected);
        }
        let job = s.pending_job(id)?;
        if !h.destroyed
            && super::replacing(id)
            && let Some(j) = &job
            && j.native_replacement()
            && j.goes_back().is_none()
        {
            return Ok(
                json!({"pool":id,"recordState":"enrolled","schedule":s.schedule(id)?,
                "revision":h.tip(),"job":null,"name":j.layout.name,
                "rebuild":{"stage":COPY,"changed":true,"unattended":true}}),
            );
        }
        let state = if h.destroyed {
            "destroyed"
        } else if job.is_some() {
            "fenced"
        } else if !h.settled() {
            "needsReplay"
        } else if h.head.is_none() {
            "uncommitted"
        } else {
            "enrolled"
        };
        let mut value = json!({"pool":id,"recordState":state,"schedule":s.schedule(id)?,"revision":h.tip(),"job":job.as_ref().map(|j|json!({"id":j.id,"kind":j.operation,"name":j.layout.name,"planSha256":j.plan_digest}))});
        if h.origin.is_some()
            && h.head.is_some()
            && super::adoption::pending(&s.journal, id)?.is_none()
        {
            value["adopted"] = json!(true);
        }
        if let Some(replacement) = super::cache_replace::pending(s, id)? {
            if h.settled() {
                let l = s.verified_layout(id)?;
                value["canAbortCacheReplacement"] =
                    json!(h.tip().is_some_and(|r| replacement.original(r, &l)));
            }
            value["cacheReplacement"] = json!(replacement);
            value["nextAction"] = json!("resume-cache-replace");
            value["recordState"] = json!("fenced");
        }
        if let Some(head) = &h.head
            && head.required.iter().any(|m| m.luks.is_some())
        {
            value["encryption"] = super::crypto::status(&s.journal, id, &head.required)?;
            // Ticket expiry is live state and must never change a reviewed plan.
            value["needsDiskKey"] = json!(super::crypto::needs_disk_key(id, &value["encryption"]));
            if value["encryption"]["locked"] == true && state == "enrolled" {
                // Missing/conflicting media or a loss incident needs
                // owner review even when no mapper survived the reboot.
                value["name"] = json!(s.verified_layout(id)?.name);
                value["recordState"] = json!("locked");
                return Ok(value);
            }
        }
        if value["cacheReplacement"].is_object() {
            return Ok(value);
        }
        if let Some(j) = &job {
            if j.operation == enzimos_server_protocol::SmartOperation::SmartPoolDestroy {
                value["job"]["members"] = json!(j.layout.members);
                value["job"]["folders"] = json!(
                    j.layout
                        .folders
                        .iter()
                        .map(|f| (&f.id, &f.name))
                        .collect::<Vec<_>>()
                );
            }
            let mut action = s.stopped_action(j)?;
            if action == "resume"
                && super::parity::rebuild::unsaved_in(&s.journal, id, &j.moving())?
            {
                // The areas can't be mounted for writing any more.
                action = "inspect";
                value["job"]["damaged"] = json!(true);
            }
            value["nextAction"] = json!(action);
            value["job"]["returning"] = json!(j.goes_back().is_some());
            if action == "adjudicate" {
                value["decision"] = decision_inventory(s, id)?;
            }
            if matches!(action, "inspect" | "adjudicate")
                && !j.moving().is_empty()
                && let Some(head) = &h.head
            {
                value["job"]["absent"] = json!(
                    head.absent()
                        .map(|m| m.disk.serial.clone())
                        .collect::<Vec<_>>()
                );
                if action == "inspect"
                    && j.native_replacement()
                    && head.absent().any(|m| j.cache_blocks_loss(&m.records_guid))
                {
                    value["job"]["cacheBlocked"] = json!(true);
                }
                let lost = head.absent().map(|m| m.records_guid.as_str());
                if j.lost_target(lost) && !j.degraded_repair() {
                    value["job"]["goBack"] = json!(j.replaced_by().map(|(old, new)| {
                        let disk = |id: &str| {
                            let m = j.layout.members.iter().find(|m| m.records_guid == id);
                            m.map(|m| [&m.disk.model, &m.disk.serial])
                        };
                        json!({"old":disk(old),"new":disk(new)})
                    }));
                }
            }
        }
        if state == "needsReplay"
            && !h.preparing()
            && let Ok(decision) = decision_inventory(s, id)
        {
            value["decision"] = decision;
        }
        if state == "uncommitted" && h.origin.is_none() {
            let plan: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            value["planSha256"] = json!(plan_digest(&plan));
            value["provision"] = json!({"confirm":plan["request"]["name"],"action": if s.partial_format(id)? {"discard-provision"} else if s.journal.exists(&format!("pools/{id}/geometry"))? {"finish-provision"} else {"abandon-provision"}});
        }
        if state == "uncommitted"
            && let Some(origin) = &h.origin
        {
            let plan: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            value["recordState"] = json!("adopting");
            value["provision"] = json!({"action":"import","confirm":plan["request"]["name"],"revision":origin.revision});
        }
        if state == "enrolled" {
            // Keep the sample that predates the evidence, even on reuse.
            let old = observed(id, read_from);
            let reuse = old.is_some();
            let (layout, mut trees, disks) = match old {
                Some(old) => (old.layout, old.trees, Some(old.disks)),
                None => {
                    let disks = h
                        .head
                        .as_ref()
                        .and_then(|head| super::quiet::disks(&head.required));
                    (s.verified_layout(id)?, Trees::new(), disks)
                }
            };
            let revision = h.tip().ok_or_else(|| invalid("missing head"))?;
            if !super::pool_busy(id)
                && let Ok(Some(job)) = super::ssd_tier::FastMirrorCreateJob::pending(s, id)
                && job.cancellable(&layout)
            {
                value["unfinishedMirror"] = json!({"homeId":job.home_id,"name":job.folder_name});
            }
            value["inventory"] = inventory_with(s, id, &layout, revision, &mut trees)?;
            value["inventory"]["protectedReplace"] =
                super::parity::reshape::live::offers(s, id, &layout)?;
            let disks = if reuse {
                disks
            } else {
                probe = disks.and_then(|before| {
                    super::quiet::Probe::checked(before, super::quiet::disks(&layout.members)?)
                });
                probe.as_ref().map(|p| p.after.clone())
            };
            let v = &value["inventory"];
            if v["health"] == "ok"
                && v["opening"] == false
                && v["preparing"].as_array().is_some_and(Vec::is_empty)
                && v["deviceChange"].is_null()
                && v["activeExpandJob"].is_null()
                && layout.retired.is_empty()
                && value["encryption"].is_null()
                && !super::pool_busy(id)
                && let Some(disks) = disks
            {
                observation = Some(Observation {
                    disks,
                    layout: layout.clone(),
                    trees,
                });
            }
            let protections = super::fullness::protections(
                &value["inventory"],
                &super::fullness::unallocated(id, &layout, revision),
            );
            value["fullest"] = json!(super::fullness::fullest(&protections));
            value["protections"] = json!(protections);
            if let Some(found) = super::pool_check::findings(&s.journal, id, &layout)? {
                value["checkFindings"] = found;
            }
            let leaving = super::failing::leaving(id);
            let mut known = layout.members.iter().chain(&layout.retired);
            if let Some(m) = known.find(|m| Some(&m.records_guid) == leaving.as_ref()) {
                value["leaving"] = json!({"member":m.records_guid,"name":disk_name(m)});
            }
            match super::failing::offer(s, files, id) {
                Ok(Some(offer)) => value["leaveDisk"] = offer,
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(pool = %id, %e, "a failing disk was not looked at")
                }
            }
            value["damagedFolders"] =
                json!(super::pool_check::damaged_folders(&s.journal, id, &layout)?);
            if let Some(found) = super::parity::rebuild::page(&s.journal, id)? {
                value["findings"] = found;
            }
            let keep: Vec<_> = super::parity::rebuild::worth_keeping(&s.journal, id, &layout)?
                .into_iter()
                .map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial))
                .collect();
            if !keep.is_empty() {
                value["keepDisks"] = json!(keep);
            }
            if layout.areas.is_empty() && layout.folders.is_empty() {
                value["nextAction"] = json!("destroy");
            } else if let Some(copy) =
                super::parity::reshape::live::status(&s.journal, id, &layout)?
            {
                value["reshape"] = copy;
            } else if let Some(job) = super::parity::reshape::pending_job(&s.journal, id)? {
                value["reshape"] = super::parity::reshape::status(id, &layout, &job);
                let mut unused = super::parity::reshape::unused(id, &job);
                let stopped = super::absence::stopped_meanwhile(&s.journal, id)?;
                for disk in stopped.into_iter().filter(|disk| job.uses(disk)) {
                    unused.insert(disk, true);
                }
                let named = |failed: bool| {
                    let disks = layout.members.iter();
                    let disks = disks
                        .filter(|m| unused.get(&m.records_guid) == Some(&failed))
                        .map(disk_name);
                    json!(disks.collect::<Vec<_>>())
                };
                value["reshape"]["stopped"] = named(true);
                value["reshape"]["behind"] = named(false);
            } else if !layout.local.missing.is_empty()
                || s.only_copy_behind(id)?.is_some()
                || !s.stopped_apart(id)?.is_empty()
            {
                value["decision"] = decision_inventory(s, id)?;
                let mut stopped = super::absence::stopped(&s.journal, id)?;
                let lost = super::absence::incident(&s.journal, id)?;
                stopped.retain(|g| lost.contains(g));
                let verdicts = s.returned(id)?;
                value["returned"] = json!(verdicts);
                for (disk, verdict) in &verdicts {
                    if *verdict == super::absence::Returned::Different
                        && layout.local.missing.contains(disk)
                        && let Ok(Some(areas)) = s.older_now(id, disk)
                        && !areas.is_empty()
                    {
                        value["behindAreas"][disk] = json!(areas);
                    }
                }
                value["stopped"] = json!(stopped);
                for m in &layout.members {
                    if layout.local.missing.contains(&m.records_guid)
                        && super::absence::attached(m)
                        && super::crypto::needs_key(&s.journal, id, m)?
                    {
                        value["returned"][&m.records_guid] = json!("locked");
                    }
                }
                let attached = super::absence::attached;
                if let Some((next, failed)) = reopens(id, &layout, &value, &verdicts, attached) {
                    value["reopens"] = json!(next);
                    value["reopenFailed"] = json!(failed);
                }
            } else if super::adoption::unfinished(s, id, &layout)? {
                value["recordState"] = json!("adopting");
                value["provision"] = json!({"action":"finish-import","confirm":layout.name});
            } else if let Some(job) = super::parity::rebuild::current(&s.journal, id, &layout)? {
                value["rebuild"] = super::parity::rebuild::status(id, &layout, &job);
                value["rebuild"]["findings"] = value["findings"].clone();
            } else if super::pool_repairing(id) {
                // The repair is done and opens the other folders for writing again.
                value["rebuild"] = json!({"stage": "check", "changed": true, "unattended": true});
            } else if super::damage::waits_for_owner(&s.journal, id, &layout)? {
                value["repair"] = after_failed_save(&value["inventory"]);
                if value["repair"]["action"] == "scrub"
                    && let Some(only) = only_readable(s, id, &layout)?
                {
                    value["repair"]["onlyReadable"] = only;
                }
            } else if super::activation::degraded(&layout) {
                let choice = repair_choice(s, files, id, &layout)
                    .unwrap_or_else(|_| json!({"action":"inspect"}));
                let old = returned_disk(s, files, id, &layout).unwrap_or_default();
                if super::again::waits(&s.journal, id) {
                    value["repair"] = json!({"action":"repairing"});
                } else {
                    let again = super::again::offer(s, files, id, &layout, &choice, old.as_deref());
                    value["useAgain"] = json!(again.ok().map(|d| d.disk));
                    value["repair"] = choice;
                    value["oldDisk"] = json!(old);
                }
                value["repair"]["newDisk"] = json!(s.lost_new_disk(id)?.as_ref().map(disk_name));
            }
            if value["repair"]["closed"] == true {
                value["canCheckRemaining"] = json!(
                    !layout.needs_repair()
                        && layout.homes().any(|home| !layout.home_given_up(home))
                        && !super::pool_busy(id)
                );
            }
            value["givenUp"] = json!(given_up_folders(&layout));
            value["audit"] = json!(s.recent_scan(id, &layout, crate::storage::now()));
            lost_layout = Some((super::returned::copied(&s.journal, id, &layout), layout));
        }
        Ok(value)
    })();
    // A disk that hasn't answered yet doesn't make this pool damaged.
    if let Err(e) = &entry
        && super::parity::pending(e)
    {
        return Err(if super::parity::is_slow(e) {
            super::parity::slow()
        } else {
            super::unavailable(super::BUSY)
        });
    }
    let mut item = entry.unwrap_or_else(|e| {
        let mut status = json!({"pool":id,"recordState":"needsDecision"});
        if e.0 == "pool-newer" {
            status["newer"] = json!(true);
        } else if matches!(s.pending_job(id), Ok(None))
            && let Ok(decision) = decision_inventory(s, id)
        {
            status["revision"] = decision["revision"].clone();
            status["decision"] = decision;
        }
        status
    });
    item["recovery"] = guidance(&item);
    if item["recovery"]["action"] == "resume"
        && matches!(
            item["job"]["kind"].as_str(),
            Some("smart-pool-disk-remove" | "smart-pool-disk-replace" | "smart-pool-disk-rejoin")
        )
    {
        let shares = super::readiness::published_shares(id).unwrap_or_default();
        let names: Vec<_> = shares
            .iter()
            .filter(|s| !s.editing && !s.users.is_empty())
            .map(|s| s.folder.name.as_str())
            .collect();
        paused_move(&mut item["recovery"], &names);
    }
    if let Err(e) = tell_stopped(s, id, &mut item["recovery"]) {
        tracing::warn!(pool = id, %e, "stopped disks not named");
    }
    Ok(Seen {
        item,
        read_from,
        observation,
        probe,
        lost_layout,
        watch_return,
    })
}

#[test]
fn a_change_does_not_wait_for_a_read_that_waits_for_the_lock() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    let change = std::fs::File::open(dir.path()).unwrap();
    store.journal.look().unwrap();
    change.try_lock().unwrap();
    std::thread::scope(|s| {
        let settled = s.spawn(|| store.journal.settle(Duration::from_secs(20)));
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        super::look::let_reads_end();
        assert!(start.elapsed() < Duration::from_secs(2));
        super::look::changed();
        change.unlock().unwrap();
        assert!(!settled.join().unwrap().unwrap());
    });
}

#[test]
fn a_read_without_the_lock_never_mixes_two_states() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    store.journal.replace("shown", &0u32).unwrap();
    let other = std::fs::File::open(dir.path()).unwrap();
    let shown = |s: &Store| s.journal.single::<u32>("shown").unwrap();
    let read = |store: &mut Store, look: &dyn Fn(&Store) -> [u32; 2]| {
        let look = |s: &Store| {
            other.try_lock().expect("a read holds the lock");
            other.unlock().unwrap();
            look(s)
        };
        store.without_lock(std::time::Duration::from_secs(5), look)
    };
    // Nothing counts while another test writes a record.
    let counted = |store: &mut Store, look: &dyn Fn(&Store) -> [u32; 2]| {
        let start = std::time::Instant::now();
        loop {
            match read(store, look) {
                Err(_) if start.elapsed().as_secs() < 60 => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                found => return found.unwrap(),
            }
        }
    };

    let found = counted(&mut store, &|s| {
        let first = shown(s);
        if first == 0 {
            let other = super::journal::Journal::fixture(dir.path());
            other.replace("shown", &1u32).unwrap();
        }
        [first, shown(s)]
    });
    assert_eq!(found, [1, 1]);
    assert!(other.try_lock().is_err());

    let found = read(&mut store, &|s| {
        let first = shown(s);
        if first == 1 {
            assert!(s.journal.replace("shown", &3u32).is_err());
        }
        [first; 2]
    });
    assert!(found.is_err());

    let found = counted(&mut store, &|s| {
        let first = shown(s);
        if first == 1 {
            let _ = s.journal.decide(|| {
                assert!(other.try_lock().is_err());
                s.journal.replace("shown", &2u32)
            });
        }
        [first, shown(s)]
    });
    assert_eq!(found, [2, 2]);
}

pub(super) fn layout_preview(params: &Value) -> Result<Value> {
    LayoutPreviewQuery.run(params)
}

struct LayoutPreviewQuery;
impl Query for LayoutPreviewQuery {
    fn name(&self) -> &'static str {
        "smart-pool-layout-preview"
    }
    fn run(&self, params: &Value) -> Result<Value> {
        let pool_id = params["pool"]
            .as_str()
            .ok_or_else(|| invalid("missing pool"))?;
        // Reject duplicate Exact members before BTreeSet normalization.
        if let Some(raw_members) = params
            .get("policy")
            .and_then(|p| p.get("scope"))
            .and_then(|sc| sc.get("members"))
            .and_then(|m| m.as_array())
        {
            let raw: Vec<String> = raw_members
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("member identity must be a string"))
                })
                .collect::<Result<Vec<_>>>()?;
            super::policy::validate_raw_members(&raw)?;
        }
        let policy: super::policy::LayoutPolicy =
            serde_json::from_value(params["policy"].clone()).map_err(invalid)?;
        let op: super::preview::PreviewOp = if let Some(v) = params.get("op") {
            serde_json::from_value(v.clone()).map_err(invalid)?
        } else {
            super::preview::PreviewOp::CreateFolder
        };
        let requested_bytes = match params.get("requestedBytes") {
            None | Some(serde_json::Value::Null) => 0,
            Some(v) => v
                .as_u64()
                .ok_or_else(|| invalid("invalid requestedBytes: expected non-negative integer"))?,
        };
        // Strictly zero-probe: serve only from the validated in-memory snapshot cache.
        let snap = super::store::get_cached_layout_snapshot(pool_id).ok_or_else(|| {
            super::unavailable("layout preview snapshot not yet cached; activate pool first")
        })?;
        let host = super::store::get_cached_ledger()
            .ok_or_else(|| super::unavailable("admission ledger not yet cached"))?
            .budget();
        let rev = &snap.revision;
        let layout = &snap.layout;
        let captured_at = snap.captured_at;
        let cached_perf = super::store::get_cached_disk_perf(pool_id);
        let cached_extents =
            super::store::get_cached_free_extents(pool_id, &rev.digest, rev.generation);
        let (spaces, active_members): (Vec<_>, Vec<_>) = layout
            .members
            .iter()
            .map(|m| {
                let area_used: u64 = layout
                    .areas
                    .iter()
                    .filter_map(|a| a.devices.get(&m.records_guid).map(|d| d.bytes))
                    .sum();
                let parity_used: u64 = layout
                    .parity_sets
                    .iter()
                    .flat_map(|ps| {
                        std::iter::once((ps.member_bytes, &ps.members))
                            .chain(ps.extra_tiers.iter().map(|t| (t.member_bytes, &t.members)))
                    })
                    .flat_map(|(bytes, members)| {
                        members
                            .iter()
                            .filter(|pm| pm.member_guid == m.records_guid)
                            .map(move |pm| bytes.saturating_add(pm.journal_size))
                    })
                    .sum();
                let allocated = area_used.saturating_add(parity_used);
                let free_extents = cached_extents.get(&m.records_guid).copied();
                let effective_free_extents = free_extents.unwrap_or_else(|| {
                    super::provision::blank_space(m)
                        .free_extents
                        .saturating_sub(allocated.div_ceil(super::placement::EXTENT))
                });
                let space = super::placement::Space {
                    free_extents: effective_free_extents,
                    ..super::provision::blank_space(m)
                };
                let allocatable_extents = super::placement::available(&space).unwrap_or(0);
                let allocatable = allocatable_extents.saturating_mul(super::placement::EXTENT);
                let recovery_reserve = effective_free_extents
                    .saturating_sub(allocatable_extents)
                    .saturating_mul(super::placement::EXTENT);
                let perf = cached_perf.get(&m.records_guid).cloned();
                let media = perf.as_ref().map(|p| p.media).unwrap_or_else(|| {
                    std::fs::canonicalize(&m.disk.by_id)
                        .ok()
                        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                        .and_then(|k| {
                            std::fs::read_to_string(format!("/sys/block/{k}/queue/rotational")).ok()
                        })
                        .filter(|r| r.trim() == "0")
                        .map(|_| super::preview::MediaKind::Ssd)
                        .unwrap_or(super::preview::MediaKind::Hdd)
                });
                (
                    space,
                    super::preview::DiskSnapshot {
                        member_guid: m.records_guid.clone(),
                        model: m.disk.model.clone(),
                        serial: m.disk.serial.clone(),
                        size_bytes: m.disk.size_bytes,
                        allocatable_bytes: allocatable,
                        reserved_bytes: recovery_reserve.saturating_add(allocated),
                        media,
                        perf,
                        free_extents,
                    },
                )
            })
            .unzip();
        let retired_members = layout
            .retired
            .iter()
            .map(|m| m.records_guid.clone())
            .collect();
        let folders = layout
            .folders
            .iter()
            .filter(|f| f.retained_until.is_none())
            .map(|f| {
                let area = layout.areas.iter().find(|a| a.fs_uuid == f.area);
                let policy = area
                    .and_then(|a| a.policy.clone())
                    .or_else(|| {
                        area.map(|a| {
                            super::policy::LayoutPolicy::from_stage_a_area(a.preset, a.legs.len())
                        })
                    })
                    .unwrap_or_else(|| {
                        super::policy::LayoutPolicy::from_template(
                            super::policy::PresetTemplate::Safe,
                        )
                    });
                let participating_members = area.map(|a| a.legs.clone()).unwrap_or_default();
                let shared_with_siblings = layout
                    .folders
                    .iter()
                    .filter(|other| other.area == f.area && other.id != f.id)
                    .count()
                    > 0;
                super::preview::FolderSnapshot {
                    id: f.id.clone(),
                    name: f.name.clone(),
                    home_id: f.area.clone(),
                    policy,
                    participating_members,
                    shared_with_siblings,
                    striped: area.is_some_and(|a| a.striped()),
                    used_bytes: None,
                    snapshot_history_bytes: None,
                    smb_editing_active: f.grants.iter().any(|g| g.edit == Some(true)),
                }
            })
            .collect();
        let snapshot = super::preview::PoolSnapshot {
            pool_id: pool_id.to_owned(),
            generation: rev.generation,
            captured_at,
            healthy: !layout.needs_repair()
                && layout
                    .parity_sets
                    .iter()
                    .all(|ps| ps.state == super::records::ParitySetState::Ready),
            parity_storages: layout
                .parity_sets
                .iter()
                .filter(|ps| {
                    ps.state == super::records::ParitySetState::Ready
                        && !layout.home_given_up(&ps.fs_uuid)
                })
                .map(|ps| {
                    (
                        ps,
                        ps.members.iter().map(|m| m.member_guid.clone()).collect(),
                    )
                })
                .filter(|(ps, disks): &(_, BTreeSet<String>)| {
                    let mut later = ps.extra_tiers.iter().flat_map(|t| &t.members);
                    later.all(|m| disks.contains(&m.member_guid))
                })
                .map(|(_, disks)| disks)
                .collect(),
            active_members,
            retired_members,
            folders,
            physical_units_used: super::policy::physical_units(layout),
            physical_units_cap: super::policy::MAX_PHYSICAL_UNITS,
            has_pending_allocations: super::pool_busy(pool_id) || snap.has_pending_job,
        };
        let mut out = super::preview::preview(&snapshot, &host, &op, &policy, requested_bytes);
        if out.valid
            && matches!(op, super::preview::PreviewOp::CreateFolder)
            && (matches!(policy.scope, super::policy::DiskScope::Auto)
                || matches!(policy.recipe, super::policy::Recipe::Copies { n: 2 }))
            && let super::policy::Recipe::Copies { n: n @ (2 | 3) } = policy.recipe
        {
            let preset = if n == 3 {
                enzimos_server_protocol::SmartPreset::SuperSafe
            } else {
                enzimos_server_protocol::SmartPreset::Safe
            };
            let members = &out.participating_members;
            let selected: Vec<_> = spaces
                .into_iter()
                .filter(|d| members.contains(&d.member))
                .collect();
            let matches = |a: &&super::Area| {
                a.preset == preset
                    && a.exclusive_folder.is_none()
                    && a.legs.len() == members.len()
                    && a.legs.iter().all(|member| members.contains(member))
            };
            let existing = layout.areas.iter().filter(matches).find(|a| a.striped());
            let ordinary = layout.areas.iter().filter(matches).find(|a| !a.striped());
            let initial_bytes = 1 << 30;
            let stripe = super::provision::striped_candidate(preset, &selected)?
                && super::placement::initial_capacity(preset, &selected)? >= initial_bytes;
            let chosen = existing.or(ordinary.filter(|_| !stripe));
            if let Some(area) = chosen {
                out.existing_area = Some(area.fs_uuid.clone());
            } else {
                if ordinary.is_none() {
                    out.usable_bytes = super::placement::initial_capacity(preset, &selected)?;
                }
                out.initial_area_bytes = Some(initial_bytes);
                if let Err(error) = super::provision::place_area(
                    layout,
                    preset,
                    &selected,
                    Some(members),
                    initial_bytes,
                ) {
                    out.valid = false;
                    out.refusals.push(super::policy::PolicyRefusal {
                        code: "initial-area-capacity".into(),
                        message: error.1,
                    });
                }
            }
        }
        serde_json::to_value(out).map_err(invalid)
    }
}

pub(super) fn detect_member_media(m: &super::Member) -> super::preview::MediaKind {
    std::fs::canonicalize(&m.disk.by_id)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .and_then(|k| std::fs::read_to_string(format!("/sys/block/{k}/queue/rotational")).ok())
        .filter(|r| r.trim() == "0")
        .map(|_| super::preview::MediaKind::Ssd)
        .unwrap_or(super::preview::MediaKind::Hdd)
}

pub fn register(
    mut registry: Registry,
    queries: Queries,
    state: &StateFiles,
    mount: Option<IntentMount>,
) -> (Registry, Queries) {
    let Some(mount) = mount else {
        return (registry, queries);
    };
    for kind in [
        "smart-folder-preset-set",
        "smart-folder-accept-conversion",
        "smart-folder-restore-retained",
        "smart-folder-share",
        "smart-folder-create",
        "smart-unsafe-folder-create",
        "smart-parity-folder-create",
        "smart-fast-mirror-folder-create",
        "smart-fast-mirror-replace",
        "smart-fast-mirror-one-side",
        "smart-cache-attach",
        "smart-cache-replace",
        "smart-cache-detach",
        "smart-folder-snapshot",
        "smart-folder-snapshot-policy-set",
        "smart-folder-snapshot-delete",
        "smart-folder-delete",
        "smart-folder-restore-deleted",
        "smart-folder-purge-deleted",
        "smart-pool-schedule-set",
        "smart-pool-area-create",
        "smart-parity-set-create",
        "smart-parity-expand",
        "smart-parity-evacuate",
        "smart-parity-set-reshape",
        "smart-parity-set-scrub",
        "smart-parity-set-maintenance",
        "smart-pool-calibrate-disks",
        "smart-folder-device-change",
        "smart-pool-disk-add",
        "smart-fast-discard",
        "smart-pool-audit",
        "smart-pool-reassign-owners",
        "smart-pool-disk-remove",
        "smart-pool-disk-replace",
        "smart-pool-disk-rejoin",
        super::again::KIND,
        "smart-pool-grow",
        "smart-pool-import",
        "smart-pool-create",
        "smart-pool-scrub",
        "smart-pool-destroy",
        "smart-pool-job-control",
        "smart-pool-adjudicate",
    ] {
        registry = registry.with(Operation::new(kind, &mount, state));
    }
    let mut queries = queries
        .with(super::crypto::Control(mount.clone(), "smart-pool-unlock"))
        .with(super::crypto::Control(
            mount.clone(),
            "smart-pool-rotate-key",
        ))
        .with(Status(mount.clone(), state.clone()))
        .with(super::found::Found(mount.clone()))
        .with(LayoutPreviewQuery);
    for kind in [
        "smart-pool-space",
        "smart-pool-repair-findings",
        "smart-pool-failure-preview",
        "smart-pool-recovery-kit",
    ] {
        queries = queries.with(Forecast {
            mount: mount.clone(),
            kind,
        });
    }
    (registry, queries)
}

#[test]
fn pending_job_cache_guard_refreshes_on_cleanup_and_retains_when_job_remains() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::fixture(dir.path(), true).unwrap();
    let pool_id = "deadbeef000000000000000000000001";
    let dummy_mount = IntentMount {
        filesystem_uuid: "10000000-0000-0000-0000-000000000001".into(),
        subvolume_id: 256,
    };
    let rev = super::Revision {
        installation: store.installation().to_owned(),
        pool: pool_id.into(),
        digest: "d1".into(),
        generation: 1,
        writer_epoch: 0,
        grant_epoch: 0,
        txid: "t1".into(),
        parent: None,
        min_reader: 4,
        min_writer: 4,
    };
    let layout = super::Layout {
        local: Default::default(),
        name: "p".into(),
        members: vec![],
        retired: vec![],
        areas: vec![],
        folders: vec![],
        parity_sets: vec![],
        fast_mirrors: vec![],
        cache_attachments: vec![],
        writers_active: None,
        active_writer_homes: Default::default(),
    };
    super::store::cache_layout_snapshot(pool_id, &rev, &layout, 100, false);
    assert!(
        !super::store::get_cached_layout_snapshot(pool_id)
            .unwrap()
            .has_pending_job
    );

    {
        use std::os::unix::fs::PermissionsExt;
        let pdir = dir.path().join(format!("pools/{pool_id}"));
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::set_permissions(&pdir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    store.journal.create(&super::jobs::path(pool_id)).unwrap();
    let pjob_path = format!("pools/{pool_id}/parity-create-job");
    let job = super::parity::ParityCreateJob {
        pool: pool_id.into(),
        home_id: "h1".into(),
        members: vec![],
        member_bytes: 256 << 20,
        journal_mib: 8,
        phase: super::parity::ParityCreatePhase::Provisioning,
        progress: std::collections::BTreeMap::new(),
        proved_members: vec![],
        md_uuid: None,
        fs_uuid: None,
        folder: None,
    };
    store.journal.replace(&pjob_path, &Some(&job)).unwrap();
    {
        let mut g = PendingJobCacheGuard::new(&dummy_mount);
        g.arm(pool_id);
        assert!(
            super::store::get_cached_layout_snapshot(pool_id)
                .unwrap()
                .has_pending_job
        );
        g.refresh_with(&store);
    }
    assert!(
        super::store::get_cached_layout_snapshot(pool_id)
            .unwrap()
            .has_pending_job
    );

    store
        .journal
        .replace(&pjob_path, &None::<super::parity::ParityCreateJob>)
        .unwrap();
    {
        let mut g = PendingJobCacheGuard::new(&dummy_mount);
        g.arm(pool_id);
        assert!(
            super::store::get_cached_layout_snapshot(pool_id)
                .unwrap()
                .has_pending_job
        );
        g.refresh_with(&store);
    }
    assert!(
        !super::store::get_cached_layout_snapshot(pool_id)
            .unwrap()
            .has_pending_job
    );

    {
        let mut g = PendingJobCacheGuard::new(&dummy_mount);
        g.arm(pool_id);
    }
    assert!(
        super::store::get_cached_layout_snapshot(pool_id)
            .unwrap()
            .has_pending_job
    );
}
