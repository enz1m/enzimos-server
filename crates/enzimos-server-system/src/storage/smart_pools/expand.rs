//! Background expansion of a Protected home onto additional disks after erasing and verifying the new volumes.
use super::backend::PendingJobCacheGuard;
use super::parity::{self, ParityExpandJob, ParityExpandPhase, span};
use super::records::{Layout, ParitySet, ParityTier, Revision, TierKind};
use super::writers::cohort::{Cohort, stopping};
use super::{Result, Store, invalid, readiness, require};
use crate::operation::Refusal;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

// This display record outlives preparation. Keeping RUNNING set instead
// would also allow unrelated changes during attachment.
static ATTACHING: Mutex<BTreeMap<String, serde_json::Value>> = Mutex::new(BTreeMap::new());

struct Attaching<'a>(&'a str);

impl Drop for Attaching<'_> {
    fn drop(&mut self) {
        ATTACHING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

pub(crate) fn refresh_growth(status: &mut serde_json::Value) {
    for pool in status["pools"].as_array_mut().into_iter().flatten() {
        let Some(id) = pool["pool"].as_str() else {
            continue;
        };
        let attaching = ATTACHING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned();
        let inv = &mut pool["inventory"];
        if !inv.is_object() {
            continue;
        }
        if let Some(mut job) = attaching {
            // Enrollment and growth can share one operation. The cached
            // inventory can still be from before the disk was enrolled.
            inv["members"] = job["members"].take();
            job.as_object_mut().unwrap().remove("members");
            inv["activeExpandJob"] = job;
        }
        if inv["activeExpandJob"].is_object() {
            // The inventory can predate the unplug. Check the device links
            // on each request without taking the pool's storage lock.
            let missing: Vec<_> = inv["members"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| {
                    m["disk"]["byId"]
                        .as_str()
                        .is_some_and(crate::storage::silent::gone)
                })
                .filter_map(|m| m["records_guid"].as_str())
                .collect();
            let ids = serde_json::json!(missing);
            inv["activeExpandJob"]["missingMembers"] = ids;
        }
    }
}

#[test]
fn attachment_refreshes_missing_members_on_a_cached_inventory() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("member");
    std::fs::write(&path, []).unwrap();
    let id = "growing";
    let cached = json!({"pools":[{"pool":id,"inventory":{
        "members":[],
        "activeExpandJob":{"phase":"provisioning","foldersClosed":false}
    }}]});
    let _attachment = Attaching(id);
    ATTACHING.lock().unwrap().insert(
        id.into(),
        json!({"phase":"addingDevice","foldersClosed":true,
            "members":[{"records_guid":"left","disk":{"byId":path}}]}),
    );
    let mut before = cached.clone();
    refresh_growth(&mut before);
    let job = &before["pools"][0]["inventory"]["activeExpandJob"];
    assert_eq!(job["foldersClosed"], true);
    assert_eq!(job["missingMembers"], json!([]));
    std::fs::remove_file(path).unwrap();
    let mut after = cached;
    refresh_growth(&mut after);
    let job = &after["pools"][0]["inventory"]["activeExpandJob"];
    assert_eq!(job["missingMembers"], json!(["left"]));
}

/// The pools being grown.
static RUNNING: Mutex<BTreeMap<String, State>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
pub(super) struct State {
    /// The name of the new volume, and the disks that get one.
    volume: String,
    members: Vec<String>,
    asked_to_stop: bool,
    /// Bytes erased so far on the disk whose turn it is.
    wiped: u64,
    /// Who has files open, once only that is in the way.
    waits_for: Option<String>,
    /// The folders were closed when somebody opened one again.
    closed: bool,
    /// This is the first room of a new home.
    creates: bool,
    /// Too late to stop it.
    finishing: bool,
}

impl State {
    fn of(job: &ParityExpandJob) -> Self {
        Self {
            volume: span::tier_lv_name(&job.home_id, job.tier_index),
            members: job.members.clone(),
            ..Self::default()
        }
    }

    pub(super) fn creating(job: &parity::ParityCreateJob) -> Self {
        Self {
            volume: parity::parity_lv_name(&job.home_id),
            members: job.members.clone(),
            creates: true,
            ..Self::default()
        }
    }
}

pub(super) const STOPPED: &str = "smart-growing-stopped";

pub(super) struct Running<'a>(&'a str);

impl<'a> Running<'a> {
    pub(super) fn begin(pool: &'a str, state: State) -> Self {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pool.to_owned(), state);
        Self(pool)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

/// New room is being prepared. Nothing in use has changed yet.
pub(super) fn running(pool: &str) -> bool {
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(pool)
}

/// A new home is being prepared, instead of more room for an old one.
pub(super) fn creating(pool: &str) -> bool {
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(pool)
        .is_some_and(|s| s.creates)
}

/// From here on a new home can't be stopped, but its pool stays usable.
pub(super) fn finishing(pool: &str) -> Result<()> {
    wanted(pool, 0)?;
    if let Some(state) = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(pool)
    {
        state.finishing = true;
    }
    Ok(())
}

/// Whether this volume is new room that isn't part of the pool yet.
pub(super) fn prepares(pool: &str, member: &str, volume: &str) -> bool {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    running
        .get(pool)
        .is_some_and(|s| s.volume == volume && s.members.iter().any(|m| m == member))
}

/// Asks the growth to give back what it has prepared. It will, unless it is
/// already past that and this says no.
pub(super) fn stop(pool: &str) -> bool {
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(pool)
        .filter(|state| !state.finishing)
        .map(|state| state.asked_to_stop = true)
        .is_some()
}

/// From here on the growth can't be stopped.
fn commit(pool: &str) -> Result<()> {
    let state = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(pool);
    if state.is_some_and(|s| s.asked_to_stop) {
        return Err(Refusal(STOPPED, "Nothing was changed.".into()));
    }
    Ok(())
}

fn wanted(pool: &str, wiped: u64) -> Result<()> {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = running.get_mut(pool) {
        state.wiped = wiped;
        if state.asked_to_stop {
            return Err(Refusal(STOPPED, "Nothing was changed.".into()));
        }
    }
    Ok(())
}

pub(super) fn waits_for(pool: &str) -> Option<String> {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    running.get(pool)?.waits_for.clone()
}

pub(super) fn folders_closed(pool: &str) -> bool {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    running.get(pool).is_some_and(|s| s.closed)
}

/// Every disk is erased and then read back.
pub(super) fn percent(job: &ParityExpandJob) -> u64 {
    let read: u64 = job.progress.values().map(|p| p.next_offset).sum();
    let erased = job.member_bytes * job.progress.len() as u64
        + RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&job.pool)
            .map_or(0, |s| s.wiped);
    let all = (job.member_bytes * job.members.len() as u64 * 2).max(1);
    ((read + erased).saturating_mul(100) / all).min(100)
}

pub(super) struct Growth {
    pub(super) home_id: String,
    pub(super) tier_index: u32,
    pub(super) kind: TierKind,
    pub(super) members: Vec<String>,
    pub(super) member_bytes: u64,
}

/// What a Parity tier of so many disks holds. Two disks are copies.
pub(super) fn tier_bytes(member_bytes: u64, disks: usize) -> u64 {
    member_bytes.saturating_mul(disks as u64 - 1)
}

fn record(pool: &str) -> String {
    format!("pools/{pool}/parity-expand-job")
}

fn reservation(pool: &str, job: &ParityExpandJob) -> String {
    format!("{pool}:{}:expand-t{}", job.home_id, job.tier_index)
}

fn tier(job: &ParityExpandJob, devid: u64) -> Result<ParityTier> {
    let missing = || invalid("missing array of the new storage");
    Ok(ParityTier {
        tier_index: job.tier_index,
        kind: job.kind,
        md_uuid: job.md_uuid.clone().ok_or_else(missing)?,
        devid,
        data_offset_sectors: job.data_offset_sectors.ok_or_else(missing)?,
        chunk_bytes: match job.kind {
            TierKind::Raid5Ppl => parity::RAID5_CHUNK_BYTES,
            TierKind::Raid1Mirror => 0,
        },
        member_bytes: job.member_bytes,
        state: super::records::ParitySetState::Ready,
        members: job.proved_members.clone(),
    })
}

fn with_tier(layout: &Layout, home: &str, tier: ParityTier) -> Result<Layout> {
    let mut next = layout.clone();
    next.parity_sets
        .iter_mut()
        .find(|p| p.home_id == home)
        .ok_or_else(|| invalid("unknown parity set"))?
        .extra_tiers
        .push(tier);
    super::policy::check_record_budget(&next, true)?;
    Ok(next)
}

/// Removes what was prepared for a growth that did not attach it. The record
/// stays until that has worked.
pub(super) fn discard(
    s: &mut Store,
    pool: &str,
    layout: &Layout,
    job: &ParityExpandJob,
) -> Result<()> {
    span::cleanup_extra_tier_devices(
        pool,
        &job.home_id,
        job.tier_index,
        &job.members,
        &layout.members,
    )?;
    let mut ledger = s.admission_ledger()?;
    if ledger.release_slices(&reservation(pool, job)) {
        s.save_admission_ledger(&ledger)?;
    }
    s.journal.replace(&record(pool), &None::<ParityExpandJob>)
}

/// The caller holds the pool's lease and has checked the plan.
pub(super) fn run(
    s: &mut Store,
    pool: &str,
    growth: Growth,
    digest: &str,
    guard: &mut PendingJobCacheGuard,
) -> Result<(ParityTier, Revision)> {
    let layout = *s.verified_layout(pool)?;
    let set = layout
        .parity_sets
        .iter()
        .find(|p| p.home_id == growth.home_id)
        .cloned()
        .ok_or_else(|| invalid("unknown parity set"))?;
    let dir = parity::mount_path(pool, &growth.home_id);
    let new = tier_bytes(growth.member_bytes, growth.members.len());
    super::keep::require_room_for_tier(&dir, new)?;
    let path = record(pool);
    if s.journal.exists(&path)?
        && let Some(old) = s.journal.single::<Option<ParityExpandJob>>(&path)?
    {
        require(
            matches!(
                old.phase,
                ParityExpandPhase::Provisioning | ParityExpandPhase::ArrayCreating
            ),
            "The Protected folders are still getting space from another disk.",
        )?;
        discard(s, pool, &layout, &old)?;
    }
    let mut ledger = s.admission_ledger()?;
    let journal_mib = set
        .members
        .first()
        .map(|m| (m.journal_size >> 20) as u32)
        .unwrap_or(ledger.default_journal_mib);
    let mut job = ParityExpandJob {
        pool: pool.to_owned(),
        home_id: growth.home_id,
        tier_index: growth.tier_index,
        kind: growth.kind,
        members: growth.members,
        member_bytes: growth.member_bytes,
        journal_mib,
        phase: ParityExpandPhase::Provisioning,
        progress: Default::default(),
        proved_members: Vec::new(),
        md_uuid: None,
        data_offset_sectors: None,
        devid: None,
    };
    ledger.admit_slices(
        reservation(pool, &job),
        super::ledger::MappingEntry {
            pool: pool.to_owned(),
            home_id: job.home_id.clone(),
            role: super::ledger::MappingRole::Initialising,
            journal_mib,
            count: job.members.len(),
        },
    )?;
    s.save_admission_ledger(&ledger)?;
    s.journal.replace(&path, &Some(&job))?;
    guard.arm(pool);
    let running = Running::begin(pool, State::of(&job));
    let ready = prepare(s, &layout, &mut job).and_then(|()| close(s, &layout, &set, &job));
    let _attachment = Attaching(pool);
    if ready.is_ok() {
        ATTACHING.lock().unwrap_or_else(|e| e.into_inner()).insert(
            pool.to_owned(),
            serde_json::json!({
                "members":layout.members, "homeId":job.home_id, "tierIndex":job.tier_index, "kind":job.kind,
                "phase":"addingDevice", "foldersClosed":true, "percent":percent(&job),
                "bytesProved":job.member_bytes.saturating_mul(job.members.len() as u64),
                "totalBytes":job.member_bytes.saturating_mul(job.members.len() as u64)
            }),
        );
    }
    let ready = ready
        // Files may have been saved since the first look.
        .and_then(|()| super::keep::require_room_for_tier(&dir, new));
    drop(running);
    if let Err(e) = ready {
        if let Err(e) = discard(s, pool, &layout, &job) {
            tracing::warn!(pool, %e, "unused new storage not forgotten");
        }
        guard.refresh_with(s);
        return Err(e);
    }

    // From here on an interruption is finished by the next activation.
    job.phase = ParityExpandPhase::AddingDevice;
    s.journal.replace(&path, &Some(&job))?;
    let md = span::tier_md_path(pool, &job.home_id, job.tier_index);
    let devid = s.unlocked(|away| {
        span::attach_tier_to_btrfs(&dir, &md, &mut job, |j| away.record(&path, &Some(j)))
    })?;
    let tier = tier(&job, devid)?;
    let base = s
        .history(pool)?
        .tip()
        .cloned()
        .ok_or_else(|| invalid("missing pool head"))?;
    let next = with_tier(&*s.verified_layout(pool)?, &job.home_id, tier.clone())?;
    let disks = next
        .members
        .iter()
        .cloned()
        .map(super::media::RecordDisk::open)
        .collect::<Result<Vec<_>>>()?;
    let revision = s.commit(
        pool,
        Some(&base),
        enzimos_server_protocol::SmartOperation::SmartPoolGrow,
        digest,
        &next,
        &disks,
    )?;
    if !Cohort::lookup_all(pool).is_empty() {
        readiness::advance_writers(&base, &revision, &next)?;
        Cohort::advance_pool_heads(pool, &revision);
    }
    if let Some(updated) = next.parity_sets.iter().find(|p| p.home_id == job.home_id) {
        parity::session::sync_tiers(&s.journal, pool, updated)?;
        let mut ledger = s.admission_ledger()?;
        ledger.release_slices(&reservation(pool, &job));
        let steady = format!("{pool}:{}:steady", job.home_id);
        if let Some(entry) = ledger.mappings.get_mut(&steady) {
            entry.count = updated.total_slice_count();
        }
        s.save_admission_ledger(&ledger)?;
    }
    s.journal.replace(&path, &None::<ParityExpandJob>)?;
    guard.refresh_with(s);
    Ok((tier, revision))
}

pub(super) fn go_on(pool: &str, layout: &Layout, wiped: u64) -> Result<()> {
    require(!stopping(), "the server is stopping")?;
    wanted(pool, wiped)?;
    // Whoever lost a disk must not have to wait hours to replace it.
    let used = |m: &str| layout.homes().any(|h| layout.home_uses(h, |g| g == m));
    require(
        layout
            .members
            .iter()
            .all(|m| super::absence::attached(m) || !used(&m.records_guid)),
        "A disk of this pool is missing or failing. Replace it first.",
    )
}

/// The long part.
fn prepare(s: &mut Store, layout: &Layout, job: &mut ParityExpandJob) -> Result<()> {
    let pool = job.pool.clone();
    let path = record(&pool);
    let go_on = |wiped| go_on(&pool, layout, wiped);
    let journal_bytes = u64::from(job.journal_mib) << 20;
    // Folders can grow while the lock is given up, so the space on all the
    // disks is taken first.
    for m in &layout.members {
        if job.members.contains(&m.records_guid) {
            let bytes = job.member_bytes.saturating_add(journal_bytes);
            span::create_tier_volume(&pool, m, &job.home_id, job.tier_index, bytes)?;
            super::pause("expand-reserved");
        }
    }
    s.unlocked(|away| {
        for guid in job.members.clone() {
            let member = layout
                .members
                .iter()
                .find(|m| m.records_guid == guid)
                .ok_or_else(|| invalid("missing pool member"))?;
            let (home, index, bytes) = (job.home_id.clone(), job.tier_index, job.member_bytes);
            let proved = span::provision_and_prove_tier_member(
                &pool,
                member,
                &home,
                index,
                bytes,
                journal_bytes,
                (layout.parity_sets.iter())
                    .find(|p| p.home_id == home)
                    .and_then(|p| p.marks.as_ref()),
                None,
                None,
                go_on,
                |progress| {
                    go_on(0)?;
                    job.progress.insert(guid.clone(), progress.clone());
                    away.record(&path, &Some(&*job))
                },
            )?;
            job.proved_members.push(proved);
            away.record(&path, &Some(&*job))?;
        }
        super::pause("expand-prepared");
        wanted(&pool, 0)?;
        job.phase = ParityExpandPhase::ArrayCreating;
        away.record(&path, &Some(&*job))?;
        let (md_uuid, offset) = span::create_extra_tier_array(&pool, job)?;
        job.md_uuid = Some(md_uuid);
        job.data_offset_sectors = Some(offset);
        away.record(&path, &Some(&*job))
    })
}

/// Hours may have passed. The home itself and its disks have to be as they were.
fn unchanged(s: &Store, set: &ParitySet, job: &ParityExpandJob) -> Result<()> {
    let layout = s.verified_layout(&job.pool)?;
    require(
        !super::activation::degraded(&layout),
        "A disk of this pool is missing or failing. Replace it first.",
    )?;
    s.check_loss(&job.pool)?;
    require(
        layout.parity_sets.contains(set)
            && !layout
                .cache_attachments
                .iter()
                .any(|c| c.home_id == set.home_id)
            && job
                .members
                .iter()
                .all(|g| layout.members.iter().any(|m| m.records_guid == *g)),
        "The pool changed while its new space was prepared. Try again.",
    )?;
    with_tier(
        &layout,
        &set.home_id,
        tier(job, u64::from(job.tier_index) + 1)?,
    )
    .map(drop)
}

/// Waits until nobody has files open in this home, for as long as it takes.
/// The new room is ready and saving goes on, so nothing is lost by waiting.
fn wait(s: &mut Store, set: &ParitySet, pool: &str) -> Result<()> {
    // Copying many files leaves short gaps in which none is open.
    let mut quiet = 0;
    while quiet < 3 {
        let layout = *s.verified_layout(pool)?;
        go_on(pool, &layout, 0)?;
        let (names, shared) = s.unlocked(|_| {
            let names = readiness::users_of_home(pool, &layout, &set.fs_uuid);
            std::thread::sleep(Duration::from_secs(2));
            let names = names.unwrap_or_else(|e| {
                tracing::warn!(pool, %e, "open files not known");
                ["Samba".to_owned()].into()
            });
            let shared = readiness::any_shared(&layout, &set.fs_uuid).unwrap_or(false);
            Ok((names, shared))
        })?;
        quiet = if names.is_empty() { quiet + 1 } else { 0 };
        let names = names.into_iter().collect::<Vec<_>>().join(", ");
        if let Some(state) = RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(pool)
        {
            state.waits_for = Some(names).filter(|n| !n.is_empty());
            state.closed &= !shared;
        }
    }
    Ok(())
}

/// The folders of this home close for the moment the new room is attached.
fn close(s: &mut Store, layout: &Layout, set: &ParitySet, job: &ParityExpandJob) -> Result<()> {
    let (pool, area) = (&job.pool, &set.fs_uuid);
    loop {
        wait(s, set, pool)?;
        commit(pool)?;
        unchanged(s, set, job)?;
        let Some(writers) = Cohort::lookup_home(pool, area) else {
            break;
        };
        // Nothing may share the folders again until they are retired. While
        // someone changes who may use the pool, this waits like for open files.
        let changing = super::access::Changing::begin(pool);
        if changing.is_ok() && writers.close_admission()? {
            // Samba drains while its workers may still wait for Store.
            let closed = s.unlocked(|_| {
                Ok(readiness::stop_area_folders(pool, area)
                    .and_then(|()| readiness::detach_area_folders(layout, area)))
            })?;
            match closed {
                Ok(()) => {
                    writers.retire(s)?;
                    break;
                }
                Err(e) => tracing::warn!(pool, %e, "folders opened again before the growth"),
            }
        }
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).insert(
            pool.clone(),
            State {
                closed: true,
                ..State::of(job)
            },
        );
    }
    unchanged(s, set, job)
}
