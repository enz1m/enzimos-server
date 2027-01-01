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
    /// Bytes erased on disks still being formatted.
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
pub(super) fn stop(s: &mut Store, pool: &str) -> Result<bool> {
    let mut jobs = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = jobs.get_mut(pool).filter(|state| !state.finishing) {
        state.asked_to_stop = true;
        let growing = !state.creates;
        drop(jobs);
        if growing {
            forget(s, pool)?;
        }
        return Ok(true);
    }
    drop(jobs);
    if !super::pool_busy(pool) && can_stop(s, pool) {
        let _lease = super::acquire_pool_lease(pool, "smart-parity-expand")?;
        forget(s, pool)?;
        release_unused(s, pool)?;
        return Ok(true);
    }
    Ok(false)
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
    let erased = job.member_bytes
        * job.progress.values().filter(|p| p.size_bytes > 0).count() as u64
        + RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&job.pool)
            .map_or(0, |s| s.wiped);
    let all = (job.member_bytes * job.members.len() as u64 * 2).max(1);
    ((read + erased).saturating_mul(100) / all).min(100)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Growth {
    pub(super) home_id: String,
    pub(super) tier_index: u32,
    pub(super) kind: TierKind,
    pub(super) members: Vec<String>,
    pub(super) member_bytes: u64,
}

// Older releases understand the work record and ignore this choice.
// Only the two together can authorize an automatic continuation.
#[derive(serde::Serialize, serde::Deserialize)]
struct Request {
    growth: Growth,
    fs_uuid: String,
    failures: u8,
    reason: String,
}

fn request(pool: &str) -> String {
    format!("pools/{pool}/parity-growth")
}

fn read(s: &Store, pool: &str) -> Result<Option<Request>> {
    let path = request(pool);
    if s.journal.exists(&path)? {
        s.journal.single(&path)
    } else {
        Ok(None)
    }
}

fn forget(s: &Store, pool: &str) -> Result<()> {
    if s.journal.exists(&request(pool))? {
        s.journal.replace(&request(pool), &None::<Request>)?;
    }
    Ok(())
}

pub(super) fn confirmed() -> Result<()> {
    require(
        crate::update::automation_ready(),
        "Wait for the server to finish checking the update, then try again.",
    )
}

fn work(s: &Store, pool: &str) -> Result<Option<ParityExpandJob>> {
    let path = record(pool);
    if !s.journal.exists(&path)? {
        return Ok(None);
    }
    s.journal.single(&path)
}

fn preparing(phase: ParityExpandPhase) -> bool {
    matches!(
        phase,
        ParityExpandPhase::Provisioning | ParityExpandPhase::ArrayCreating
    )
}

pub(super) fn pending(s: &Store, pool: &str) -> Result<Option<ParityExpandJob>> {
    Ok(work(s, pool)?.filter(|j| j.pool == pool && preparing(j.phase)))
}

// A sibling can keep writing, but cannot commit a second layout while
// Btrfs is attaching the new tier. Check under Store before logging a resize.
pub(super) fn allow_resize(s: &Store, pool: &str) -> Result<()> {
    if work(s, pool)?.is_some_and(|job| !preparing(job.phase)) {
        return Err(Refusal(
            parity::PENDING,
            "New space is being attached. This folder can’t grow yet. Try again shortly.".into(),
        ));
    }
    Ok(())
}

#[test]
fn sibling_resize_waits_only_while_attaching() {
    use ParityExpandPhase::*;
    let (_dir, s, pool, _, _, _) = super::tests::setup();
    let mut job = ParityExpandJob {
        pool: pool.clone(),
        home_id: "protected".into(),
        tier_index: 1,
        kind: TierKind::Raid1Mirror,
        members: vec![],
        member_bytes: 0,
        journal_mib: 0,
        phase: Provisioning,
        progress: Default::default(),
        proved_members: vec![],
        md_uuid: None,
        data_offset_sectors: None,
        devid: None,
    };
    for phase in [
        Provisioning,
        ArrayCreating,
        AddingDevice,
        ConvertingMetadata,
        Committing,
    ] {
        job.phase = phase;
        s.journal.replace(&record(&pool), &Some(&job)).unwrap();
        let decision = allow_resize(&s, &pool);
        if matches!(phase, Provisioning | ArrayCreating) {
            decision.unwrap()
        } else {
            assert!(parity::pending(&decision.unwrap_err()));
        }
    }
    s.journal
        .replace(&record(&pool), &None::<ParityExpandJob>)
        .unwrap();
    allow_resize(&s, &pool).unwrap();
}

fn release_unused(s: &mut Store, pool: &str) -> Result<()> {
    if let Some(job) = pending(s, pool)? {
        let layout = s.verified_layout(pool)?;
        discard(s, pool, &layout, &job)?;
    }
    Ok(())
}

pub(super) fn can_stop(s: &Store, pool: &str) -> bool {
    match read(s, pool) {
        Ok(Some(r)) if r.failures >= 2 => pending(s, pool).is_ok_and(|j| j.is_some()),
        Ok(None) => false,
        _ => true,
    }
}

pub(super) fn status(s: &Store, pool: &str, layout: &Layout) -> Option<String> {
    let r = match read(s, pool) {
        Ok(Some(r)) => r,
        Ok(None) => return None,
        Err(_) => return Some("unreadable".into()),
    };
    let job = pending(s, pool).ok().flatten();
    Some(if r.failures >= 2 && job.is_none() {
        r.reason
    } else if !job.is_some_and(|j| r.matches(&j)) || !r.selected(layout) {
        "changed".into()
    } else if layout
        .members
        .iter()
        .any(|m| r.growth.members.contains(&m.records_guid) && !super::absence::attached(m))
    {
        "disconnected".into()
    } else if r.failures > 0 {
        "retrying".into()
    } else {
        "waiting".into()
    })
}

impl Request {
    fn selected(&self, layout: &Layout) -> bool {
        let g = &self.growth;
        layout.parity_sets.iter().any(|set| {
            set.home_id == g.home_id
                && set.fs_uuid == self.fs_uuid
                && set.next_tier_index() == g.tier_index
                && !layout.home_given_up(&set.fs_uuid)
                && set.supports_spanning()
        }) && !layout
            .cache_attachments
            .iter()
            .any(|c| c.home_id == g.home_id)
            && g.members
                .iter()
                .all(|id| layout.members.iter().any(|m| m.records_guid == *id))
    }

    fn matches(&self, job: &ParityExpandJob) -> bool {
        let g = &self.growth;
        job.home_id == g.home_id
            && job.tier_index == g.tier_index
            && job.kind == g.kind
            && job.members == g.members
            && job.member_bytes == g.member_bytes
    }
}

pub(super) fn resume(s: &Store, mount: &super::IntentMount, pool: &str) -> bool {
    // Older versions discard unattached jobs. A leftover choice alone
    // must not start work when the server is upgraded again.
    match pending(s, pool) {
        Ok(Some(_)) => (),
        Ok(None) => return false,
        Err(_) => return true,
    }
    if !super::pool_busy(pool) && !stopping() && crate::update::automation_ready() {
        let mount = mount.clone();
        let pool = pool.to_owned();
        std::thread::spawn(move || {
            if let Err(e) = retry(&mount, &pool) {
                tracing::warn!(pool, %e, "protected growth deferred");
            }
        });
    }
    true
}

fn retry(mount: &super::IntentMount, pool: &str) -> Result<()> {
    let mut guard = PendingJobCacheGuard::new(mount);
    let mut s = Store::open_wait(mount.clone(), Duration::from_secs(5))?;
    confirmed()?;
    let Some(job) = pending(&s, pool)? else {
        return Ok(());
    };
    let lease = super::acquire_pool_lease(pool, "smart-parity-expand")?;
    if stopping() || s.has_active_job(pool)? || super::pool_checking(pool) {
        return Ok(());
    }
    let Some(mut r) = read(&s, pool)?.filter(|r| r.failures < 2) else {
        return release_unused(&mut s, pool);
    };
    if !r.matches(&job) {
        return Ok(());
    }
    s.check_pool_admitted(pool)?;
    s.check_loss(pool)?;
    let layout = s.verified_layout(pool)?;
    if layout.needs_repair() || !layout.local.missing.is_empty() {
        return Ok(());
    }
    super::ready::require_done(&layout)?;
    let g = &r.growth;
    if !r.selected(&layout) {
        return Ok(());
    }
    let set = layout
        .parity_sets
        .iter()
        .find(|p| p.home_id == g.home_id)
        .ok_or_else(|| invalid("unknown parity set"))?;
    if set.state != super::records::ParitySetState::Ready
        || super::backend::awaits_check(&s, pool, &layout, &set.fs_uuid)
    {
        return Ok(());
    }
    parity::session::writable(&s.journal, pool, set)?;
    super::backend::check_autogrow_safety(
        &s,
        pool,
        &crate::storage::state::StateFiles::system(),
        true,
        &layout,
    )?;
    let _changing = super::silent_disk::Changing::begin(pool);
    let digest = super::records::digest(&super::records::encode(g)?);
    let result = run_inner(&mut s, pool, g.clone(), &digest, &mut guard, Some(&r));
    if let Err(e) = result {
        tracing::warn!(pool, %e, "growth could not continue");
        if !stopping()
            && !FENCED.lock().map_err(super::unavailable)?.contains(pool)
            && read(&s, pool)?.is_some()
        {
            r.failures += 1;
            r.reason = if e.0 == super::keep::TOO_FULL || e.1 == "not enough unused space" {
                "space"
            } else {
                "prepare"
            }
            .into();
            s.journal.replace(&request(pool), &Some(&r))?;
            if r.failures >= 2 {
                release_unused(&mut s, pool)?;
            }
        }
    }
    drop(s);
    drop(lease);
    readiness::refresh_soon(mount);
    Ok(())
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

fn unused(job: &ParityExpandJob, pool: &str, layout: &Layout) -> bool {
    job.pool == pool
        && job.tier_index > 0
        && matches!(
            job.phase,
            ParityExpandPhase::Provisioning | ParityExpandPhase::ArrayCreating
        )
        && layout
            .parity_sets
            .iter()
            .any(|set| set.home_id == job.home_id && set.next_tier_index() == job.tier_index)
}

// The fields come from the same LVM report as the normal inventory.
pub(super) fn reserved(
    job: &ParityExpandJob,
    pool: &str,
    layout: &Layout,
    m: &super::Member,
    f: &[&str],
) -> bool {
    let Some(bytes) = job
        .member_bytes
        .checked_add(u64::from(job.journal_mib) << 20)
    else {
        return false;
    };
    let extent = super::placement::EXTENT;
    unused(job, pool, layout)
        && job.members.contains(&m.records_guid)
        && f.len() == 7
        && f[0] == span::tier_lv_name(&job.home_id, job.tier_index)
        && f[1] == "linear"
        && f[3] == m.vg_uuid
        && !f[6].is_empty()
        && f[2].split(',').any(|t| t == "enz_lv")
        && f[2]
            .split(',')
            .any(|t| t == span::tier_lv_tag(&job.home_id, job.tier_index))
        && f[5]
            .parse::<u64>()
            .is_ok_and(|n| n % extent == 0 && n >= bytes && n - bytes < extent)
        && job
            .progress
            .get(&m.records_guid)
            .is_none_or(|p| p.lv_uuid == f[6])
}

fn check_volume(
    job: &ParityExpandJob,
    layout: &Layout,
    m: &super::Member,
    new: bool,
) -> Result<Option<String>> {
    let lv = span::tier_lv_path(&job.pool, m, &job.home_id, job.tier_index);
    let name = span::tier_dm_name(&job.pool, &m.records_guid, &job.home_id, job.tier_index);
    let proof = job.progress.get(&m.records_guid);
    let dm = proof
        .map(|p| p.dm_uuid.as_str())
        .filter(|id| !id.is_empty());
    super::guard::verify_dm_identity(&name, dm, Some(&lv))?;
    let out = super::linux::lvm_on(
        m,
        "lvs",
        &[
            "--all",
            "--noheadings",
            "--separator",
            "|",
            "--units",
            "b",
            "--nosuffix",
            "-o",
            super::linux::LV_FIELDS,
            &super::provision::vg(&job.pool, m),
        ],
    )?;
    for row in out.lines() {
        let f = row.split('|').map(str::trim).collect::<Vec<_>>();
        if f[0] == span::tier_lv_name(&job.home_id, job.tier_index) {
            require(
                (new || proof.is_some()) && reserved(job, &job.pool, layout, m, &f),
                "Cannot verify the new space on this disk.",
            )?;
            return Ok(Some(f[6].to_owned()));
        }
    }
    Ok(None)
}

/// A reserved tier isn't in the serving layout yet. After a reconnect its LV
/// can still refer to the departed partition even when the path exists.
fn refresh_reserved(job: &ParityExpandJob, layout: &Layout) -> Result<()> {
    use super::linux::{command, lvm_on, pv};
    use super::unavailable;

    for m in &layout.members {
        if !job.progress.contains_key(&m.records_guid) {
            continue;
        }
        crate::storage::erase::verify_partition(
            &super::crypto::raw(m),
            &m.connected_disk()?.by_id,
            2,
        )?;
        super::provision::report(&job.pool, m)?;
        let Some(uuid) = check_volume(job, layout, m, false)? else {
            // Preparation recreates a missing reservation.
            continue;
        };
        let path = span::tier_lv_path(&job.pool, m, &job.home_id, job.tier_index);
        let expected = format!(
            "LVM-{}{}",
            m.vg_uuid.replace('-', ""),
            uuid.replace('-', "")
        );
        let verify = || {
            let actual = command(
                "dmsetup",
                &["info", "-c", "--noheadings", "-o", "uuid", &path],
            )?;
            require(actual.trim() == expected, "The reserved volume changed.")
        };
        if std::path::Path::new(&path)
            .try_exists()
            .map_err(unavailable)?
        {
            verify()?;
            lvm_on(m, "lvchange", &["--refresh", &path])?;
        } else {
            lvm_on(
                m,
                "lvchange",
                &["-ay", "--activationmode", "complete", &path],
            )?;
        }
        verify()?;
        super::guard::verify_backing(&path, &pv(m))?;
    }
    Ok(())
}

/// Removes what was prepared for a growth that did not attach it. The record
/// stays until that has worked.
pub(super) fn discard(
    s: &mut Store,
    pool: &str,
    layout: &Layout,
    job: &ParityExpandJob,
) -> Result<()> {
    require(
        unused(job, pool, layout),
        "The new space may already be in use.",
    )?;
    let mut names = std::collections::BTreeSet::new();
    for guid in &job.members {
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == guid)
            .ok_or_else(|| invalid("a selected disk was replaced"))?;
        let present = check_volume(job, layout, m, false)?.is_some();
        let lv = span::tier_lv_path(pool, m, &job.home_id, job.tier_index);
        require(
            present
                == std::path::Path::new(&lv)
                    .try_exists()
                    .map_err(super::unavailable)?,
            "Cannot confirm whether the new volume is still present.",
        )?;
        names.insert(span::tier_dm_name(pool, guid, &job.home_id, job.tier_index));
    }
    super::guard::verified_md_stop(
        &span::tier_md_path(pool, &job.home_id, job.tier_index),
        job.md_uuid.as_deref(),
        &names,
    )?;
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
    run_inner(s, pool, growth, digest, guard, None)
}

// If even the second reset write failed, the journal may still name lost work.
static FENCED: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

fn run_inner(
    s: &mut Store,
    pool: &str,
    growth: Growth,
    digest: &str,
    guard: &mut PendingJobCacheGuard,
    retry: Option<&Request>,
) -> Result<(ParityTier, Revision)> {
    confirmed()?;
    require(
        !FENCED.lock().map_err(super::unavailable)?.contains(pool),
        "The server could not save disk progress. Check the system disk before trying again.",
    )?;
    if retry.is_none() {
        // Only a reviewed Stop may clear an unreadable request.
        read(s, pool)?;
    }
    let layout = *s.verified_layout(pool)?;
    let set = layout
        .parity_sets
        .iter()
        .find(|p| p.home_id == growth.home_id && !layout.home_given_up(&p.fs_uuid))
        .cloned()
        .ok_or_else(|| invalid("unknown parity set"))?;
    let dir = parity::mount_path(pool, &growth.home_id);
    let new = tier_bytes(growth.member_bytes, growth.members.len());
    super::keep::require_room_for_tier(&dir, new)?;
    let path = record(pool);
    let mut progress = BTreeMap::new();
    let mut continuing = false;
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
        if old.phase == ParityExpandPhase::Provisioning && retry.is_some_and(|r| r.matches(&old)) {
            refresh_reserved(&old, &layout)?;
            continuing = true;
            progress = old.progress;
        } else {
            discard(s, pool, &layout, &old)?;
        }
    }
    let mut ledger = s.admission_ledger()?;
    let journal_mib = set
        .members
        .first()
        .map(|m| (m.journal_size >> 20) as u32)
        .unwrap_or(ledger.default_journal_mib);
    let choice = Request {
        growth: growth.clone(),
        fs_uuid: set.fs_uuid.clone(),
        failures: 0,
        reason: String::new(),
    };
    let mut job = ParityExpandJob {
        pool: pool.to_owned(),
        home_id: growth.home_id,
        tier_index: growth.tier_index,
        kind: growth.kind,
        members: growth.members,
        member_bytes: growth.member_bytes,
        journal_mib,
        phase: ParityExpandPhase::Provisioning,
        progress,
        proved_members: Vec::new(),
        md_uuid: None,
        data_offset_sectors: None,
        devid: None,
    };
    if retry.is_some() {
        require(
            set.supports_spanning()
                && !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == set.home_id),
            "The layout changed during growth.",
        )?;
        for guid in &job.members {
            let m = layout
                .members
                .iter()
                .find(|m| &m.records_guid == guid)
                .ok_or_else(|| invalid("a selected disk was replaced"))?;
            let path = span::tier_lv_path(pool, m, &job.home_id, job.tier_index);
            if !std::path::Path::new(&path)
                .try_exists()
                .map_err(super::unavailable)?
            {
                let (_, free_extents) = super::provision::report(pool, m)?;
                let space = super::placement::Space {
                    free_extents,
                    ..super::provision::blank_space(m)
                };
                require(
                    super::placement::available(&space)? * super::placement::EXTENT
                        >= job.member_bytes,
                    "not enough unused space",
                )?;
            }
        }
        ledger.release_slices(&reservation(pool, &job));
    }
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
    if retry.is_none() {
        confirmed()?;
        s.journal.replace(&request(pool), &Some(choice))?;
        super::activation::resume_later();
    }
    s.save_admission_ledger(&ledger)?;
    s.journal.replace(&path, &Some(&job))?;
    guard.arm(pool);
    let running = Running::begin(pool, State::of(&job));
    let ready =
        prepare(s, &layout, &mut job, continuing).and_then(|()| close(s, &layout, &set, &job));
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
        super::activation::resume_later();
        if e.0 != STOPPED && read(s, pool)?.is_some() {
            return Err(e);
        }
        if let Err(e) = discard(s, pool, &layout, &job) {
            tracing::warn!(pool, %e, "unused new storage not forgotten");
        }
        guard.refresh_with(s);
        return Err(e);
    }

    // From here on an interruption is finished by the next activation.
    job.phase = ParityExpandPhase::AddingDevice;
    s.journal.replace(&path, &Some(&job))?;
    forget(s, pool)?;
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
    // A reopen during the switch may have backed off on the old layout.
    super::writers::settled((pool.to_owned(), set.fs_uuid.clone()), false);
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

fn independent(a: &super::Member, b: &super::Member) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let device = |m: &super::Member| {
        let disk = m.connected_disk().ok()?;
        if disk.serial.trim().is_empty() || disk.serial != m.disk.serial || disk.id != m.disk.id {
            return None;
        }
        let node = std::fs::metadata(&disk.by_id).ok()?;
        node.file_type().is_block_device().then_some(node.rdev())
    };
    a.disk.id != b.disk.id
        && a.disk.serial != b.disk.serial
        && matches!((device(a), device(b)), (Some(x), Some(y)) if x != y)
}

fn invalidate(progress: &mut BTreeMap<String, parity::ZeroProofProgress>, member: &super::Member) {
    // The failed disk may have lost writes. Retain ownership and the other disks' proofs.
    if let Some(p) = progress.get_mut(&member.records_guid) {
        p.size_bytes = 0;
        p.wiped = 0;
        p.next_offset = 0;
        p.verified = false;
    }
}

fn disconnected(
    progress: &mut BTreeMap<String, parity::ZeroProofProgress>,
    members: &[super::Member],
    attached: impl Fn(&super::Member) -> bool,
) -> Option<Refusal> {
    let mut missing = Vec::new();
    for member in members {
        if progress.contains_key(&member.records_guid) && !attached(member) {
            invalidate(progress, member);
            missing.push(super::backend::disk_name(member));
        }
    }
    (!missing.is_empty()).then(|| {
        invalid(format!(
            "Reconnect {} so the server can continue.",
            missing.join(", ")
        ))
    })
}

#[test]
fn a_shared_disconnect_invalidates_both_disks() {
    let a = super::tests::member(1);
    let b = super::tests::member(2);
    let proof = parity::ZeroProofProgress {
        lv_uuid: "reserved".into(),
        dm_uuid: "mapping".into(),
        size_bytes: 2 << 30,
        wiped: 2 << 30,
        next_offset: 1 << 30,
        verified: false,
        front: None,
    };
    let mut progress = BTreeMap::from([
        (a.records_guid.clone(), proof.clone()),
        (b.records_guid.clone(), proof.clone()),
    ]);
    let members = [a, b];
    let e = disconnected(&mut progress, &members, |_| false).unwrap();
    for m in members {
        assert!(e.1.contains(&m.disk.serial));
        let p = &progress[&m.records_guid];
        assert_eq!(p.lv_uuid, proof.lv_uuid);
        assert_eq!(
            (p.size_bytes, p.wiped, p.next_offset, p.verified),
            (0, 0, 0, false)
        );
    }
}

fn prove(
    away: &mut super::store::Away,
    layout: &Layout,
    job: &mut ParityExpandJob,
    batch: &[&super::Member],
    retry_reset: &mut bool,
) -> Result<()> {
    let (pool, home) = (job.pool.clone(), job.home_id.clone());
    let path = record(&pool);
    let (index, bytes, journal) = (
        job.tier_index,
        job.member_bytes,
        u64::from(job.journal_mib) << 20,
    );
    let marks = layout
        .parity_sets
        .iter()
        .find(|p| p.home_id == home)
        .and_then(|p| p.marks.as_ref());
    let saved = job.progress.clone();
    let shared = Mutex::new((away, &mut *job, [0u64; 2], None::<Refusal>));
    let prepare = |slot: usize, member: &super::Member| {
        let guid = &member.records_guid;
        let cancelled = std::cell::Cell::new(false);
        let update = |wiped, proof: Option<&parity::ZeroProofProgress>| {
            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
            let (away, job, active, error) = &mut *shared;

            let result = (|| {
                if let Some(e) =
                    disconnected(&mut job.progress, &layout.members, super::absence::attached)
                {
                    return Err(e);
                }
                if let Some(e) = error {
                    return Err(e.clone());
                }
                active[slot] = wiped;
                if let Err(e) = go_on(&pool, layout, active.iter().sum()) {
                    if !stopping() && e.0 != STOPPED {
                        for m in batch {
                            invalidate(&mut job.progress, m);
                        }
                    }
                    return Err(e);
                }
                if let Some(proof) = proof {
                    job.progress.insert(guid.clone(), proof.clone());
                    if let Err(e) = away.record(&path, &Some(&**job)) {
                        for m in batch {
                            invalidate(&mut job.progress, m);
                        }
                        return Err(e);
                    }
                }
                Ok(())
            })();
            if let Err(e) = &result {
                cancelled.set(true);
                error.get_or_insert_with(|| e.clone());
            }
            result
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            update(0, None)?;
            span::provision_and_prove_tier_member(
                &pool,
                member,
                &home,
                index,
                bytes,
                journal,
                marks,
                None,
                saved.get(guid).cloned(),
                |wiped| update(wiped, None),
                |proof| update(0, Some(proof)),
            )
        }));
        let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
        let (_, job, _, error) = &mut *shared;
        let failure = match outcome {
            Ok(Ok(proved)) => return Ok(proved),
            Ok(Err(e)) if cancelled.get() => return Err(e),
            Ok(Err(e)) => {
                invalidate(&mut job.progress, member);
                Refusal(
                    e.0,
                    format!("{}: {}", super::backend::disk_name(member), e.1),
                )
            }
            Err(_) => {
                for m in batch {
                    invalidate(&mut job.progress, m);
                }
                super::unavailable("preparing a disk ended badly")
            }
        };
        error.get_or_insert_with(|| failure.clone());
        Err(failure)
    };
    // Completion order must not change the recorded order of the md slots.
    let results = std::thread::scope(|scope| {
        let second = batch.get(1).map(|m| scope.spawn(|| prepare(1, m)));
        let first = prepare(0, batch[0]);
        let second = second.map(|t| {
            t.join()
                .unwrap_or_else(|_| Err(super::unavailable("preparing a disk ended badly")))
        });
        (first, second)
    });
    let (away, job, _, error) = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    let missing = disconnected(&mut job.progress, &layout.members, super::absence::attached);
    if let Some(e) = error.or(missing) {
        *retry_reset = away.record(&path, &Some(&*job)).is_err();
        return Err(e);
    }
    job.proved_members.push(results.0?);
    if let Some(second) = results.1 {
        job.proved_members.push(second?);
    }
    Ok(())
}

/// The long part.
fn prepare(
    s: &mut Store,
    layout: &Layout,
    job: &mut ParityExpandJob,
    continuing: bool,
) -> Result<()> {
    let pool = job.pool.clone();
    let path = record(&pool);
    let journal_bytes = u64::from(job.journal_mib) << 20;
    // Folders can grow while the lock is given up, so the space on all the
    // disks is taken first.
    for m in &layout.members {
        if job.members.contains(&m.records_guid) {
            let bytes = job.member_bytes.saturating_add(journal_bytes);
            let path = span::tier_lv_path(&pool, m, &job.home_id, job.tier_index);
            if !continuing
                || !std::path::Path::new(&path)
                    .try_exists()
                    .map_err(super::unavailable)?
            {
                span::create_tier_volume(&pool, m, &job.home_id, job.tier_index, bytes)?;
                job.progress.remove(&m.records_guid);
                let lv_uuid = check_volume(job, layout, m, true)?
                    .ok_or_else(|| invalid("new volume missing"))?;
                // Persist ownership before formatting or releasing the lock.
                job.progress.insert(
                    m.records_guid.clone(),
                    parity::ZeroProofProgress {
                        lv_uuid,
                        dm_uuid: String::new(),
                        size_bytes: 0,
                        wiped: 0,
                        next_offset: 0,
                        verified: false,
                        front: None,
                    },
                );
                s.journal.replace(&record(&pool), &Some(&*job))?;
            } else {
                require(
                    check_volume(job, layout, m, false)?.is_some(),
                    "missing reserved volume",
                )?;
            }
            super::pause("expand-reserved");
        }
    }
    let mut retry_reset = false;
    let result = s.unlocked(|away| {
        let disks = job
            .members
            .iter()
            .map(|g| {
                layout
                    .members
                    .iter()
                    .find(|m| m.records_guid == *g)
                    .ok_or_else(|| invalid("missing pool member"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut left = disks.as_slice();
        while !left.is_empty() {
            let count = if left.len() >= 2 && independent(left[0], left[1]) {
                2
            } else {
                1
            };
            let (batch, rest) = left.split_at(count);
            prove(away, layout, job, batch, &mut retry_reset)?;
            left = rest;
        }
        super::pause("expand-prepared");
        wanted(&pool, 0)?;
        job.phase = ParityExpandPhase::ArrayCreating;
        away.record(&path, &Some(&*job))?;
        let (md_uuid, offset) = span::create_extra_tier_array(&pool, job)?;
        job.md_uuid = Some(md_uuid);
        job.data_offset_sectors = Some(offset);
        away.record(&path, &Some(&*job))
    });
    if retry_reset && let Err(e) = s.journal.replace(&path, &Some(&*job)) {
        FENCED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pool);
        return Err(e);
    }
    result
}

/// Hours may have passed. The home itself and its disks have to be as they were.
fn unchanged(s: &Store, set: &ParitySet, job: &ParityExpandJob) -> Result<()> {
    let layout = s.verified_layout(&job.pool)?;
    require(
        !layout.needs_repair(),
        "A disk of this pool is missing or failing. Replace it first.",
    )?;
    s.check_loss(&job.pool)?;
    require(
        layout.parity_sets.contains(set)
            && !layout.home_given_up(&set.fs_uuid)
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
