//! Exclusive per-pool writer admission. No client chooses a device or job.
pub mod admission;
pub mod budget;
pub mod channel;
pub mod cohort;
pub(super) mod extents;
pub mod package;
pub(super) mod permits;
pub(super) mod priority;
pub(super) mod recent;
pub mod request;
pub(super) mod stripes;
use super::absence::Returned;
use super::{Area, Folder, Layout, Result, Revision, Store, activation, growth, invalid, require};
use enzimos_server_protocol::{SmartGrant, SmartOperation};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Why a folder with editors is read-only at the moment.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EditingHold {
    /// Nobody has decided yet what to do about the missing disk.
    DiskMissing,
    /// The disk is back, but nothing proves that its copies are the latest.
    DiskChanged,
    /// The disk keeps coming and going.
    DiskUnreliable,
    /// Some of its files are only on the missing disk.
    Unreadable,
    /// Too many disks were gone at once, and the last save is incomplete.
    CutOff,
    /// The pool goes on without the disk, but this folder has no full
    /// protection until it is replaced.
    NeedsRepair,
    MissingCopy,
    CheckFailed,
    Checking,
    /// A folder's files move to other disks.
    Moving,
    /// A program still used the files when the pool was to be opened.
    Opening,
    /// Opening for saving will be tried again.
    Reopening,
    OpenFailed,
    /// What was being saved during a power cut is read first.
    Rereading,
}

struct Attempt {
    since: Instant,
    next: Instant,
    failures: u32,
    /// Only Samba was in the way.
    shared: bool,
    /// No later attempt can work.
    pointless: bool,
}

/// Homes whose writers could not be opened again, by pool and home. A repeated
/// failure is retried less often.
static ATTEMPTS: std::sync::Mutex<BTreeMap<(String, String), Attempt>> =
    std::sync::Mutex::new(BTreeMap::new());

fn attempts() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), Attempt>> {
    ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn due(key: &(String, String)) -> bool {
    attempts().get(key).is_none_or(|a| a.next <= Instant::now())
}

/// Whether the last attempt failed. The next one may still be some time away.
pub(super) fn failed(key: &(String, String)) -> bool {
    attempts().contains_key(key)
}

/// Whether it failed so often that waiting for the next attempt is no answer.
pub(super) fn hopeless(key: &(String, String)) -> bool {
    attempts().get(key).is_some_and(|a| a.failures >= 3)
}

/// Drops the attempts of this kind for homes that need none any more.
pub(super) fn forget_attempts(pool: &str, kind: &str, still: &BTreeSet<String>) {
    attempts().retain(|(p, key), _| {
        p != pool
            || key
                .strip_prefix(kind)
                .is_none_or(|home| still.contains(home))
    });
}

/// Another attempt can't work, whatever changes.
pub(super) fn pointless(key: &(String, String)) -> bool {
    attempts().get(key).is_some_and(|a| a.pointless)
}

pub(super) fn give_up(key: &(String, String)) {
    settled(key.clone(), true);
    if let Some(a) = attempts().get_mut(key) {
        a.failures = 3;
        a.pointless = true;
    }
}

pub(super) fn settled(key: (String, String), failed: bool) {
    let mut map = attempts();
    if !failed {
        map.remove(&key);
        return;
    }
    let failures = map.get(&key).map_or(0, |a| a.failures) + 1;
    let since = map.get(&key).map_or_else(Instant::now, |a| a.since);
    let wait = Duration::from_secs((15u64 << failures.min(6)).min(600));
    map.insert(
        key,
        Attempt {
            since,
            next: Instant::now() + wait,
            failures,
            shared: false,
            pointless: false,
        },
    );
}

/// A concurrent change invalidates this attempt, not the disks, and one that
/// hasn't answered yet proves nothing. Keep the refresh pending so it checks
/// the new revision and grants from scratch.
fn record_reopen(key: (String, String), opened: &Result<()>) {
    if opened
        .as_ref()
        .is_err_and(|e| e.1 == CHANGED_MEANWHILE || super::parity::is_slow(e))
    {
        let now = Instant::now();
        attempts().insert(
            key,
            Attempt {
                since: now,
                next: now,
                failures: 0,
                shared: false,
                pointless: false,
            },
        );
    } else {
        settled(key, opened.is_err());
    }
}

#[test]
fn a_concurrent_cache_change_leaves_editing_due_at_the_next_refresh() {
    let key = ("cache-change".to_owned(), "photos".to_owned());
    record_reopen(key.clone(), &Err(super::invalid(CHANGED_MEANWHILE)));
    assert!(failed(&key) && due(&key));
    record_reopen(key.clone(), &Err(super::invalid("disk unavailable")));
    assert!(!due(&key));
    record_reopen(key.clone(), &Ok(()));
    assert!(!failed(&key));
}

fn note_shared(key: &(String, String), e: &super::Refusal) {
    if e.1 == super::readiness::STILL_SHARED
        && let Some(a) = attempts().get_mut(key)
    {
        a.shared = true;
    }
}

fn reopening(pool: &str, area: &str) -> bool {
    attempts()
        .get(&(pool.to_owned(), area.to_owned()))
        .is_some_and(|a| a.shared)
}

pub(super) const CHANGED_MEANWHILE: &str = "the pool changed while its folders were closed";

/// Homes that did not open because a program still used their files, by pool.
/// Without a home, the whole pool.
static IN_THE_WAY: std::sync::Mutex<BTreeSet<(String, String)>> =
    std::sync::Mutex::new(BTreeSet::new());

fn in_the_way() -> std::sync::MutexGuard<'static, BTreeSet<(String, String)>> {
    IN_THE_WAY.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn opening(pool: &str, area: Option<&str>) -> bool {
    in_the_way()
        .iter()
        .any(|(p, a)| p == pool && (a.is_empty() || area.is_none_or(|area| a == area)))
}

fn note_opened(key: &(String, String), opened: &Result<()>) {
    let mut waiting = in_the_way();
    if matches!(opened, Err(e) if e.1.contains("target is busy")) {
        // The program can end at any time, so the wait stays short.
        settled(key.clone(), false);
        waiting.insert(key.clone());
    } else {
        let all = key.1.is_empty();
        waiting.retain(|k| k != key && !(all && k.0 == key.0));
    }
}

fn opened_path(pool: &str) -> String {
    format!("pools/{pool}/opened-writers")
}

/// Lost with the process, so the next one verifies these homes again.
fn verified_epochs() -> Result<std::sync::MutexGuard<'static, BTreeSet<String>>> {
    static EPOCHS: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    EPOCHS
        .lock()
        .map_err(|_| super::unavailable("writer epochs unavailable"))
}

/// Typed home descriptor for SMB writer admission, budgeting, and mount verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterHome {
    Area { fs_uuid: String },
    ParitySet { home_id: String, fs_uuid: String },
    FastMirror { home_id: String, fs_uuid: String },
}

impl WriterHome {
    pub fn resolve(layout: &Layout, fs_uuid: &str) -> Option<Self> {
        if layout.areas.iter().any(|a| a.fs_uuid == fs_uuid) {
            return Some(Self::Area {
                fs_uuid: fs_uuid.to_owned(),
            });
        }
        if let Some(ps) = layout.parity_sets.iter().find(|p| p.fs_uuid == fs_uuid) {
            return Some(Self::ParitySet {
                home_id: ps.home_id.clone(),
                fs_uuid: ps.fs_uuid.clone(),
            });
        }
        if let Some(fm) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == fs_uuid) {
            return Some(Self::FastMirror {
                home_id: fm.home_id.clone(),
                fs_uuid: fm.fs_uuid.clone(),
            });
        }
        None
    }

    pub fn fs_uuid(&self) -> &str {
        match self {
            Self::Area { fs_uuid }
            | Self::ParitySet { fs_uuid, .. }
            | Self::FastMirror { fs_uuid, .. } => fs_uuid,
        }
    }
}

pub(super) fn cache_attachment_for_home<'a>(
    layout: &'a Layout,
    fs_uuid: &str,
) -> Option<&'a super::ssd_tier::CacheAttachmentRecord> {
    if let Some(ps) = layout.parity_sets.iter().find(|p| p.fs_uuid == fs_uuid) {
        return layout
            .cache_attachments
            .iter()
            .find(|c| c.home_id == ps.home_id);
    }
    let bare = fs_uuid.replace('-', "");
    layout
        .cache_attachments
        .iter()
        .find(|c| c.home_id == bare || c.home_id == fs_uuid)
}

pub(super) fn home_has_attached_cache(layout: &Layout, fs_uuid: &str) -> bool {
    cache_attachment_for_home(layout, fs_uuid).is_some_and(|c| {
        matches!(
            c.ownership,
            super::ssd_tier::CacheOwnership::Attached { .. }
        )
    })
}

pub fn is_growable_area(area: &Area) -> bool {
    area.legs.len() >= 2
}

pub fn eligible(layout: &Layout, area: &Area) -> bool {
    let cache = cache_attachment_for_home(layout, &area.fs_uuid);
    let n = area.legs.len();
    if super::health::profiles(area.preset, n).is_err()
        || cache.is_some_and(|ca| {
            n > 1
                || !matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::Attached { .. }
                        | super::ssd_tier::CacheOwnership::Bypassed { .. }
                )
        })
    {
        return false;
    }
    let distinct_legs: BTreeSet<&str> = area.legs.iter().map(String::as_str).collect();
    // Only the survivor could finish growing after the other disk was retired.
    let bytes = area
        .devices
        .iter()
        .filter(|(id, _)| {
            n != 2
                || area.preset != enzimos_server_protocol::SmartPreset::Safe
                || !layout.retired.iter().any(|m| m.records_guid == **id)
        })
        .map(|(_, d)| d.bytes);
    distinct_legs.len() == n
        && area.devices.len() == n
        && bytes.clone().min() == bytes.max()
        && area.legs.iter().all(|id| {
            area.devices.contains_key(id)
                && (layout.lost(id) || layout.members.iter().any(|m| m.records_guid == *id))
        })
        && !layout.home_closed(&area.fs_uuid)
}

pub fn home_eligible_static(layout: &Layout, fs_uuid: &str) -> bool {
    match WriterHome::resolve(layout, fs_uuid) {
        Some(WriterHome::Area { .. }) => layout
            .areas
            .iter()
            .find(|a| a.fs_uuid == fs_uuid)
            .is_some_and(|a| eligible(layout, a)),
        Some(WriterHome::ParitySet { home_id, .. }) => layout
            .parity_sets
            .iter()
            .find(|p| p.home_id == home_id)
            .is_some_and(|_| {
                !layout.home_closed(fs_uuid)
                    && cache_attachment_for_home(layout, fs_uuid).is_none_or(|ca| {
                        matches!(
                            ca.ownership,
                            super::ssd_tier::CacheOwnership::Attached { .. }
                                | super::ssd_tier::CacheOwnership::Bypassed { .. }
                        )
                    })
            }),
        Some(WriterHome::FastMirror { home_id, .. }) => {
            !layout.home_closed(fs_uuid) && layout.fast_mirrors.iter().any(|f| f.home_id == home_id)
        }
        None => false,
    }
}

pub(super) fn home_eligible(store: &Store, pool: &str, layout: &Layout, fs_uuid: &str) -> bool {
    if !home_eligible_static(layout, fs_uuid) {
        return false;
    }
    if let Some(WriterHome::ParitySet { home_id, .. }) = WriterHome::resolve(layout, fs_uuid) {
        return store.check_parity_admitted(pool, &home_id).is_ok()
            && !activation::parity_unresolved_scrub(&store.journal, pool, &home_id);
    }
    true
}

pub(super) fn home_mount_path(pool: &str, layout: &Layout, fs_uuid: &str) -> Result<String> {
    match WriterHome::resolve(layout, fs_uuid) {
        Some(WriterHome::Area { .. }) => Ok(activation::path(pool, fs_uuid)),
        Some(WriterHome::ParitySet { home_id, .. }) => {
            Ok(super::parity::mount_path(pool, &home_id))
        }
        Some(WriterHome::FastMirror { home_id, .. }) => {
            Ok(super::ssd_tier::fast_mirror_mount_path(pool, &home_id))
        }
        None => Err(invalid("unknown writer home")),
    }
}

// An attached cache is the only valid backing device, even when the origin UUID matches.
pub(super) fn home_expected_backing_devs(
    pool: &str,
    layout: &Layout,
    fs_uuid: &str,
) -> Result<Vec<String>> {
    if let Some(ca) = cache_attachment_for_home(layout, fs_uuid)
        && matches!(
            ca.ownership,
            super::ssd_tier::CacheOwnership::Attached { .. }
        )
        // Without its SSD it is only read, straight from the disks.
        && !(layout.cache_lost(&ca.home_id) && ca.exclusively_write_through())
    {
        return Ok(vec![format!(
            "/dev/mapper/{}",
            super::ssd_tier::cache_dm_name(pool, &ca.home_id)
        )]);
    }
    match WriterHome::resolve(layout, fs_uuid) {
        Some(WriterHome::Area { .. }) => {
            let a = layout
                .areas
                .iter()
                .find(|a| a.fs_uuid == fs_uuid)
                .ok_or_else(|| invalid("missing writer area"))?;
            Ok(layout
                .members
                .iter()
                .filter(|m| a.legs.contains(&m.records_guid) && !layout.lost(&m.records_guid))
                .map(|m| activation::lv_path(pool, m, &a.fs_uuid))
                .collect())
        }
        Some(WriterHome::ParitySet { home_id, .. }) => {
            Ok(vec![super::parity::md_device_path(pool, &home_id)])
        }
        Some(WriterHome::FastMirror { home_id, .. }) => {
            Ok(vec![super::ssd_tier::fast_mirror_md_path(pool, &home_id)])
        }
        None => Err(invalid("unknown writer home")),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Capacity {
    Ready,
    Grow(u64),
    Full,
}

/// Inputs are *per leg*, in bytes, after metadata and other commitments.
/// Uses the smallest extension allowance across all participating legs. A speculative early grow must never cause a spurious disk-full response.
pub fn capacity_for_legs(
    available: u64,
    required: u64,
    preferred: u64,
    extendable: &[u64],
) -> Capacity {
    let q = growth::QUANTUM;
    let limit = extendable.iter().copied().min().unwrap_or(0) / q;
    let need = required.saturating_sub(available).div_ceil(q);
    let goal = preferred
        .max(required)
        .saturating_sub(available)
        .div_ceil(q);
    if need > limit {
        return Capacity::Full;
    }
    let steps = if goal <= limit { goal } else { need };
    if steps == 0 {
        Capacity::Ready
    } else {
        Capacity::Grow(steps * q)
    }
}

pub fn capacity(available: u64, required: u64, preferred: u64, extendable: [u64; 2]) -> Capacity {
    capacity_for_legs(available, required, preferred, &extendable)
}

// Growth checks every volume against the committed layout. A mirror being
// created has private volumes, and a replacement needs its original base.
// Return the normal temporary hold before draining permits or fencing writers.
fn allow_resize(s: &Store, pool: &str) -> Result<()> {
    if super::ssd_tier::FastMirrorCreateJob::pending(s, pool)?.is_some() {
        return Err(crate::operation::Refusal(
            super::parity::PENDING,
            "This folder can grow again after Fast mirror creation finishes or is cancelled."
                .into(),
        ));
    }
    if super::replacing(pool)
        || s.pending_job(pool)?
            .is_some_and(|job| job.native_replacement())
    {
        return Err(crate::operation::Refusal(
            super::parity::PENDING,
            "This folder can grow again after the disk replacement finishes.".into(),
        ));
    }
    super::expand::allow_resize(s, pool)
}

impl Store {
    /// Restore the usual initial headroom before a long job pins the
    /// geometry. Use the same serialized extension as a live editor.
    pub(super) fn prime_writers(&mut self, pool: &str) -> Result<bool> {
        let mut grew = false;
        for home in cohort::Cohort::lookup_all(pool) {
            let layout = self.verified_layout(pool)?;
            let area = &home.area;
            if !home.admitting()
                || layout.home_degraded(area)
                || cache_attachment_for_home(&layout, area).is_some()
                || !layout
                    .areas
                    .iter()
                    .any(|a| a.fs_uuid == *area && eligible(&layout, a))
            {
                continue;
            }
            let charge = budget::Charge {
                data: 0,
                metadata: 4 << 20,
                allocate: false,
                deletes: true,
            };
            let held = BTreeMap::new();
            if let Capacity::Grow(delta) = budget::checked_assess(
                self,
                pool,
                &layout,
                area,
                charge,
                budget::Load::default().target()?,
                &held,
            )? {
                home.extend(self, &layout, delta, &held)?;
                grew = true;
            }
        }
        Ok(grew)
    }

    /// Called only after draining mutations. The caller must measure a fresh
    /// budget after this returns and reauthorize against the new generation.
    pub fn grow_for_writers(
        &mut self,
        base: &Revision,
        area: &str,
        delta: u64,
        held_extents: &BTreeMap<String, u64>,
    ) -> Result<Revision> {
        let pool = &base.pool;
        let l = self.verified_layout(pool)?;
        super::jobs::verify_layout(base, &l)?;
        require(
            l.writer_epoch_for(area).is_none(),
            "drain and verify active writers before growth",
        )?;
        self.extend_home(base, area, delta, held_extents, &l)
    }

    /// Grows storage of a pool in which people or apps keep files open. Their
    /// saves wait for the moment it takes.
    pub(super) fn grow_open(
        &mut self,
        base: &Revision,
        layout: &Layout,
        area: &str,
        delta: u64,
    ) -> Result<()> {
        let held = BTreeMap::new();
        if let Some(home) = cohort::Cohort::lookup_home(&base.pool, area) {
            home.extend(self, layout, delta, &held)?;
        } else {
            self.grow_for_writers(base, area, delta, &held)?;
            self.advance_live(base)?;
        }
        Ok(())
    }

    fn extend_home(
        &mut self,
        base: &Revision,
        area: &str,
        delta: u64,
        held_extents: &BTreeMap<String, u64>,
        l: &Layout,
    ) -> Result<Revision> {
        let pool = &base.pool;
        activation::home_writable(pool, l, area)?;
        require(!l.home_degraded(area), "a disk of this storage is missing")?;
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("missing writer home"))?;
        require(
            eligible(l, a) && cache_attachment_for_home(l, area).is_none(),
            "unsupported writer geometry",
        )?;
        self.check_loss(pool)?;
        // An extension that stopped halfway has to finish before another.
        let unfinished = self.pending_job(pool)?.filter(|j| {
            j.operation == SmartOperation::SmartPoolGrow
                && j.base.as_ref() == Some(base)
                && growth_target_area(j).as_deref() == Some(area)
        });
        let (job, delta) = if let Some(job) = unfinished {
            let delta = job.steps.iter().find_map(|s| match s {
                super::jobs::Step::Extend { from, to, .. } => to.checked_sub(*from),
                _ => None,
            });
            (job, delta.ok_or_else(|| invalid("missing growth target"))?)
        } else {
            allow_resize(self, pool)?;
            // The disks can't grow before this is gone.
            super::compact::forget_interrupted(&activation::path(pool, area), area)?;
            let steps = growth::exact_steps(pool, l, a, delta, held_extents)?;
            let digest = super::records::digest(&super::records::encode(&(base, &steps))?);
            let job = self.begin_job(base, l, SmartOperation::SmartPoolGrow, &digest, steps)?;
            (job, delta)
        };
        if l.writers_active.is_some() || super::pool_shared(pool) {
            self.drive_writer_growth(job)?;
        } else {
            self.resume_linux(pool)?;
        }
        let result = self.verified_layout(pool)?;
        let head = self
            .history(pool)?
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing grown head"))?;
        super::jobs::verify_layout(&head, &result)?;
        let grown = result
            .areas
            .iter()
            .find(|x| x.fs_uuid == area)
            .ok_or_else(|| invalid("lost writer home"))?;
        require(
            eligible(&result, grown)
                && a.devices.iter().all(|(id, d)| {
                    grown.devices.get(id).is_some_and(|new| {
                        new.uuid == d.uuid
                            && new.devid == d.devid
                            && Some(new.bytes) == d.bytes.checked_add(delta)
                    })
                }),
            "wrong grown geometry",
        )?;
        let live = activation::probe(pool, &result, grown)?;
        require(
            live.status.writable && live.bindings == grown.devices,
            "grown legs not verified",
        )?;
        self.check_loss(pool)?;
        Ok(head)
    }
}

#[test]
fn automatic_growth_uses_the_last_step_and_preserves_safe_existing_capacity() {
    use Capacity::*;
    let q = growth::QUANTUM;
    assert_eq!(capacity(1, 1, q * 2, [0, q]), Ready);
    assert_eq!(capacity(1, 2, q * 2, [q, 3 * q]), Grow(q));
    assert_eq!(capacity(0, q, q, [q, q]), Grow(q));
    assert_eq!(capacity(0, q + 1, q, [q, 2 * q]), Full);
    assert_eq!(capacity(0, 1, q * 3, [q * 3, q * 3]), Grow(3 * q));
    assert_eq!(capacity(0, u64::MAX, u64::MAX, [u64::MAX; 2]), Full);
}

/// Pure guard requiring the verified home UUID set to equal the durable active writer set.
pub fn require_all_durable_homes_verified(
    durable: &BTreeSet<String>,
    verified: &BTreeSet<String>,
) -> Result<()> {
    require(
        !durable.is_empty() && durable == verified,
        "not all durable writer homes passed replica verification",
    )
}

/// Derive the target area UUID from a growth job's `Extend` steps so multi-home pools
/// apply interrupted-resize exceptions ONLY to the growing home and verify siblings normally.
pub(super) fn growth_target_area(job: &super::jobs::Job) -> Option<String> {
    let mut found: Option<String> = None;
    for step in &job.steps {
        if let super::jobs::Step::Extend { area, .. } = step {
            if let Some(ref prev) = found
                && prev != area
            {
                return None;
            }
            found = Some(area.clone());
        }
    }
    found
}

#[test]
fn a_share_still_in_use_is_no_disk_problem() {
    let key = ("shared".to_owned(), "movies".to_owned());
    settled(key.clone(), true);
    note_shared(&key, &super::invalid("target is damaged"));
    assert!(!reopening(&key.0, &key.1));
    note_shared(&key, &super::invalid(super::readiness::STILL_SHARED));
    assert!(reopening(&key.0, &key.1));
    settled(key.clone(), false);
    assert!(!reopening(&key.0, &key.1));
}

#[test]
fn pool_closure_requires_exact_set_of_durable_writer_homes() {
    let a = "00000000-0000-0000-0000-00000000000a".to_owned();
    let b = "00000000-0000-0000-0000-00000000000b".to_owned();
    let both = BTreeSet::from([a.clone(), b.clone()]);
    let only_a = BTreeSet::from([a.clone()]);
    let only_b = BTreeSet::from([b.clone()]);
    let empty = BTreeSet::new();

    // Missing sibling B (or A) MUST refuse — never clear any epoch on partial verification!
    assert!(require_all_durable_homes_verified(&both, &only_a).is_err());
    assert!(require_all_durable_homes_verified(&both, &only_b).is_err());
    assert!(require_all_durable_homes_verified(&empty, &empty).is_err());
    // Exact match passes (both single-home legacy and multi-home).
    assert!(require_all_durable_homes_verified(&both, &both).is_ok());
    assert!(require_all_durable_homes_verified(&only_a, &only_a).is_ok());
}

impl Store {
    pub(super) fn persist_epoch_update(
        &mut self,
        base: &Revision,
        layout: &Layout,
        mutate: impl FnOnce(&mut Layout),
    ) -> Result<Revision> {
        super::jobs::verify_layout(base, layout)?;
        let mut next = layout.clone();
        mutate(&mut next);
        if !layout.local.missing.is_empty() {
            self.keep_epochs(&base.pool, layout, next)?;
            return Ok(base.clone());
        }
        self.check_loss(&base.pool)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(super::RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        next.settle_writers();
        let digest = super::records::digest(&super::records::encode(&(
            base,
            &next.writers_active,
            &next.active_writer_homes,
        ))?);
        let revision = self.maintain_layout(
            base,
            SmartOperation::SmartPoolJobControl,
            &digest,
            &next,
            &disks,
        )?;
        self.verify_writer_commit(&revision, &next, disks)?;
        if !layout.local.opened.is_empty() {
            self.journal
                .replace(&opened_path(&base.pool), &BTreeMap::<String, String>::new())?;
        }
        Ok(revision)
    }

    pub(super) fn verify_writer_commit(
        &self,
        revision: &Revision,
        next: &Layout,
        disks: Vec<super::RecordDisk>,
    ) -> Result<()> {
        for disk in &disks {
            disk.sync()?;
        }
        drop(disks);
        // Re-open by identity and require every member's decided body,
        // not just a successful local journal append.
        let observed = self.verified_layout(&revision.pool)?;
        super::jobs::verify_layout(revision, &observed)?;
        require(*observed == *next, "writer epoch readback differs")?;
        self.check_loss(&revision.pool)?;
        Ok(())
    }

    /// Not every member can take a new record now. The epochs are only this
    /// server's own note that a home was written to, so its journal is enough
    /// until the next record is made.
    fn keep_epochs(&self, pool: &str, layout: &Layout, mut next: Layout) -> Result<()> {
        next.settle_writers();
        let mut opened = layout.local.opened.clone();
        for home in layout.homes() {
            match (layout.writer_epoch_for(home), next.recorded_epoch(home)) {
                (before, Some(epoch)) if before != Some(epoch) => {
                    opened.insert(home.to_owned(), epoch.to_owned());
                }
                (Some(epoch), None) => {
                    verified_epochs()?.insert(epoch.to_owned());
                }
                _ => {}
            }
        }
        if opened != layout.local.opened {
            self.journal.replace(&opened_path(pool), &opened)?;
        }
        Ok(())
    }

    fn kept_epochs(&self, pool: &str) -> Result<BTreeMap<String, String>> {
        let path = opened_path(pool);
        if !self.journal.exists(&path)? {
            return Ok(BTreeMap::new());
        }
        self.journal.single(&path)
    }

    fn restore_epochs(&self, pool: &str, kept: &BTreeMap<String, String>) -> Result<()> {
        self.journal.replace(&opened_path(pool), kept)
    }

    pub(super) fn local(
        &self,
        pool: &str,
        missing: BTreeSet<String>,
    ) -> Result<super::records::Local> {
        Ok(super::records::Local {
            pool: Some(pool.to_owned()),
            missing,
            damaged: super::damage::recorded(&self.journal, pool)?,
            outdated: BTreeSet::new(),
            rebuilding: self
                .fast_mirror_replacement(pool)?
                .into_iter()
                .map(|job| job.home_id)
                .collect(),
            closed: (super::checksums::postponed(pool).into_iter())
                .chain(super::ssd_tier::waiting_for_owner(pool))
                .collect(),
            cache_complete: BTreeSet::new(),
            cache_waiting: BTreeMap::new(),
            opened: self.kept_epochs(pool)?,
            verified: verified_epochs()?.clone(),
            filling: super::parity::rebuild::filling(&self.journal, pool)?,
        })
    }

    /// The caller holds exclusive admission. Do not dispatch even a CREATE
    /// disposition until this returns a fresh, fully witnessed revision.
    pub fn open_writer_epoch(&mut self, base: &Revision, area: &str) -> Result<Revision> {
        let layout = self.verified_layout(&base.pool)?;
        self.check_writer_home(base, area, &layout)?;
        let epoch = super::nonce()?;
        let area_owned = area.to_owned();
        self.persist_epoch_update(base, &layout, move |next| {
            next.set_writer_home(area_owned, epoch);
        })
    }

    pub(super) fn check_writer_home(
        &self,
        base: &Revision,
        area: &str,
        layout: &Layout,
    ) -> Result<()> {
        super::jobs::verify_layout(base, layout)?;
        require(
            layout.writer_epoch_for(area).is_none(),
            "writer reconciliation required",
        )?;
        match WriterHome::resolve(layout, area) {
            Some(WriterHome::ParitySet { home_id, .. }) => {
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .ok_or_else(|| invalid("missing parity writer home"))?;
                super::parity::validate_parity_for_smb(self, &base.pool, layout, ps)?;
            }
            Some(WriterHome::FastMirror { home_id, .. }) => {
                let fm = layout
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == home_id)
                    .ok_or_else(|| invalid("missing FastMirror writer home"))?;
                super::ssd_tier::validate_fast_mirror_for_smb(&base.pool, fm, &self.journal)?;
            }
            Some(WriterHome::Area { .. }) => {
                activation::home_writable(&base.pool, layout, area)?;
                let home = layout
                    .areas
                    .iter()
                    .find(|a| a.fs_uuid == area)
                    .ok_or_else(|| invalid("missing writer home"))?;
                require(eligible(layout, home), "unqualified writer layout")?;
                if let Some(ca) = cache_attachment_for_home(layout, area)
                    && matches!(
                        ca.ownership,
                        super::ssd_tier::CacheOwnership::Attached { .. }
                    )
                {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| home.legs.contains(&m.records_guid))
                        .ok_or_else(|| invalid("missing cached area origin member"))?;
                    let origin_lv = activation::lv_path(&base.pool, m, area);
                    let root = activation::path(&base.pool, area);
                    super::ssd_tier::validate_cache_for_smb(
                        &base.pool,
                        ca,
                        &origin_lv,
                        &root,
                        Some(&self.journal),
                    )?;
                } else {
                    let live = activation::probe(&base.pool, layout, home)?;
                    require(
                        live.status.writable && live.bindings == home.devices,
                        "unverified writer legs",
                    )?;
                }
            }
            None => return Err(invalid("missing writer home")),
        }
        Ok(())
    }

    /// Home-scoped writer epoch closure: verifies `area`'s replicas offline (sync, remount ro,
    /// backing-device check, equal superblock generations, log_root == 0, device stats, scrub)
    /// BEFORE clearing ONLY `area` from `active_writer_homes`. Preserves sibling epochs untouched!
    pub(super) fn close_writer_home_epoch(
        &mut self,
        base: &Revision,
        area: &str,
        observed: u64,
    ) -> Result<Revision> {
        use super::linux::{command, mounted};
        let layout = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(base, &layout)?;
        require(
            layout.writer_epoch_for(area).is_some(),
            "writer home not active",
        )?;
        let home = WriterHome::resolve(&layout, area)
            .ok_or_else(|| invalid("missing writer home for closure"))?;
        if !matches!(home, WriterHome::FastMirror { .. }) {
            require(!layout.home_closed(area), "storage degraded")?;
        }
        for folder in layout.folders.iter().filter(|f| f.area == area) {
            require(
                super::linux::inactive(&folder.id)?,
                "Someone is still saving files. Wait a moment and try again.",
            )?;
        }
        let root = home_mount_path(&base.pool, &layout, area)?;
        if let Some(ps) = layout.parity_sets.iter().find(|ps| ps.fs_uuid == area) {
            super::parity::session::sync_readonly(&self.journal, &base.pool, ps)?;
        } else {
            require(mounted(&root, area, 5)?, "retiring home unmounted")?;
            command("btrfs", &["filesystem", "sync", &root])?;
            super::damage::refuse(&self.journal, &base.pool, &root, area)?;
            command("mount", &["-o", "remount,ro", &root])?;
            require(
                mounted(&root, area, 5)? && activation::option(&root, "ro")?,
                "retiring home remount ro failed",
            )?;
        }
        self.verify_home_offline(&base.pool, &layout, area, None)?;
        require(
            cohort::pool_loss_version(&base.pool)? == observed,
            "loss during home writer verification",
        )?;
        let area_owned = area.to_owned();
        let closed = self.persist_epoch_update(base, &layout, move |next| {
            next.clear_writer_home(&area_owned);
        })?;
        require(
            cohort::pool_loss_version(&base.pool)? == observed,
            "loss during home writer closure",
        )?;
        if let WriterHome::ParitySet { home_id, .. } = &home {
            if !activation::parity_unresolved_scrub(&self.journal, &base.pool, home_id) {
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == *home_id)
                    .ok_or_else(|| invalid("missing retiring parity home"))?;
                super::parity::session::reopen(&self.journal, &base.pool, ps)?;
            }
        } else {
            command("mount", &["-o", "remount,rw", &root])?;
        }
        Ok(closed)
    }

    // Read cached filesystem metadata through the cache, including during offline verification.
    pub(super) fn verify_home_offline(
        &self,
        pool: &str,
        layout: &Layout,
        fs_uuid: &str,
        growing_for_this_area: Option<&super::jobs::Job>,
    ) -> Result<()> {
        use super::linux::mounted;
        let home = WriterHome::resolve(layout, fs_uuid)
            .ok_or_else(|| invalid("unknown writer home for offline verification"))?;
        match home {
            WriterHome::Area { .. } if !home_has_attached_cache(layout, fs_uuid) => {
                let a = layout
                    .areas
                    .iter()
                    .find(|a| a.fs_uuid == fs_uuid)
                    .ok_or_else(|| invalid("missing writer area"))?;
                self.verify_single_home_replicas(pool, layout, a, growing_for_this_area)
            }
            WriterHome::Area { .. } => {
                let a = layout
                    .areas
                    .iter()
                    .find(|a| a.fs_uuid == fs_uuid)
                    .ok_or_else(|| invalid("missing cached writer area"))?;
                let ca = cache_attachment_for_home(layout, fs_uuid)
                    .ok_or_else(|| invalid("missing cache attachment"))?;
                let root = activation::path(pool, fs_uuid);
                require(
                    mounted(&root, fs_uuid, 5)? && activation::option(&root, "ro")?,
                    "cached home offline verification requires read-only mount",
                )?;
                let m = layout
                    .members
                    .iter()
                    .find(|m| a.legs.contains(&m.records_guid))
                    .ok_or_else(|| invalid("missing cached area origin member"))?;
                let origin_lv = activation::lv_path(pool, m, fs_uuid);
                self.no_errors_counted(pool, layout, fs_uuid, &root)?;
                super::ssd_tier::validate_cache_for_smb(
                    pool,
                    ca,
                    &origin_lv,
                    &root,
                    Some(&self.journal),
                )?;
                self.check_home_loss(pool, layout, fs_uuid)
            }
            WriterHome::ParitySet { home_id, .. } => {
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .ok_or_else(|| invalid("missing parity writer home"))?;
                let root = super::parity::mount_path(pool, &home_id);
                if activation::parity_unresolved_scrub(&self.journal, pool, &home_id) {
                    return super::parity::session::fence(&self.journal, pool, ps);
                }
                self.no_errors_counted(pool, layout, fs_uuid, &root)?;
                let verify = || {
                    super::parity::validate_parity_for_smb(self, pool, layout, ps)?;
                    super::parity::session::validate(&self.journal, pool, ps, || {
                        require(
                            mounted(&root, fs_uuid, 5)? && activation::option(&root, "ro")?,
                            "parity offline verification requires read-only mount",
                        )?;
                        self.check_home_loss(pool, layout, fs_uuid)
                    })
                };
                // Nobody saves here yet, so a slow disk gets more time.
                let until = Instant::now() + Duration::from_secs(30);
                loop {
                    match verify() {
                        Err(e) if super::parity::pending(&e) && Instant::now() < until => {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                        done => return done,
                    }
                }
            }
            WriterHome::FastMirror { home_id, .. } => {
                let fm = layout
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == home_id)
                    .ok_or_else(|| invalid("missing FastMirror writer home"))?;
                let root = super::ssd_tier::fast_mirror_mount_path(pool, &home_id);
                require(
                    mounted(&root, fs_uuid, 5)? && activation::option(&root, "ro")?,
                    "FastMirror home offline verification requires read-only mount",
                )?;
                self.no_errors_counted(pool, layout, fs_uuid, &root)?;
                if !super::ssd_tier::new_side_complete(pool, fm, &self.journal)? {
                    super::ssd_tier::validate_fast_mirror_for_smb(pool, fm, &self.journal)?;
                }
                Ok(())
            }
        }
    }

    /// A home with errors that no check has settled waits for one. The errors
    /// of a lost disk are settled with its loss.
    fn no_errors_counted(&self, pool: &str, layout: &Layout, area: &str, root: &str) -> Result<()> {
        super::damage::load(&self.journal, pool)?;
        let dir = std::fs::File::open(root).map_err(super::unavailable)?;
        if !recent::new_errors(&dir)? {
            return Ok(());
        }
        self.check_home_loss(pool, layout, area)?;
        super::damage::report(&self.journal, pool, area)?;
        Err(invalid("a disk of this storage reported errors"))
    }

    /// Reading can find damaged blocks while nobody saves. Closes such a home,
    /// so that its check starts without waiting for the next save.
    pub(super) fn note_disk_errors(&self, pool: &str, layout: &Layout) -> Result<()> {
        if super::pool_busy(pool) {
            return Ok(());
        }
        for area in layout.homes() {
            let open = cohort::Cohort::lookup_home(pool, area).is_some_and(|c| c.admitting());
            let gone = layout.members.iter().any(|m| {
                layout.home_uses(area, |id| id == m.records_guid) && !super::absence::attached(m)
            });
            if !open || gone || self.check_home_loss(pool, layout, area).is_err() {
                continue;
            }
            let dir = std::fs::File::open(home_mount_path(pool, layout, area)?)
                .map_err(super::unavailable)?;
            if recent::new_errors(&dir)? {
                super::damage::report(&self.journal, pool, area)?;
                cohort::fence_home(pool, area);
            }
        }
        Ok(())
    }

    /// Btrfs finishes each commit on all replicas before it starts the next, so
    /// an interrupted stop leaves at most one unfinished commit. Check that each replica is the
    /// recorded device, holds the last or the previous commit and reports no
    /// errors. Btrfs replays its log at the next writable mount and checks the
    /// content of every block against its checksum when it is read.
    pub(super) fn verify_single_home_replicas(
        &self,
        pool: &str,
        layout: &Layout,
        a: &Area,
        growing_for_this_area: Option<&super::jobs::Job>,
    ) -> Result<()> {
        use super::linux::{command, mounted};
        let root = activation::path(pool, &a.fs_uuid);
        require(
            mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
            "verification requires offline read-only area",
        )?;
        require(eligible(layout, a), "ineligible writer home")?;
        super::pause("writer-verify");
        {
            let live = activation::probe_growth(pool, layout, a, growing_for_this_area)?;
            require(
                live.status.writable
                    && (live.bindings == a.devices || growing_for_this_area.is_some()),
                "unverified recovery legs",
            )?;
            let allowed_refs: Vec<&str> = live.paths.iter().map(String::as_str).collect();
            require(
                super::readiness::verify_mount_backing_device_in_set(&root, &allowed_refs)?,
                "recovery root backing device mismatch",
            )?;
            if let Some(job) = growing_for_this_area {
                let mut seen = std::collections::BTreeSet::new();
                for step in &job.steps {
                    if let super::jobs::Step::Extend {
                        member, area, from, ..
                    } = step
                    {
                        require(
                            area == &a.fs_uuid
                                && seen.insert(member)
                                && a.devices.get(member).is_some_and(|d| d.bytes == *from)
                                && growth::run(job, step, false)?
                                    != super::jobs::Observation::Ambiguous,
                            "unrecognized interrupted resize",
                        )?;
                    }
                }
                require(
                    seen.len() == a.legs.len()
                        || growth::replay_area(job) == Some(a)
                            && seen.len() + 1 == a.legs.len()
                            && a.legs.iter().all(|id| seen.contains(id) != layout.lost(id)),
                    "incomplete growth ledger",
                )?;
            }
            let mut generations = BTreeSet::new();
            for member in layout
                .members
                .iter()
                .filter(|m| a.legs.contains(&m.records_guid))
            {
                super::linux::open_pv(member)?
                    .sync_all()
                    .map_err(super::unavailable)?;
                let lv = activation::lv_path(pool, member, &a.fs_uuid);
                let sb = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
                let (devid, uuid) = activation::super_identity(&sb, &a.fs_uuid)?;
                require(
                    a.devices
                        .get(&member.records_guid)
                        .is_some_and(|d| d.devid == devid && d.uuid == uuid),
                    "recovery device changed",
                )?;
                generations.insert(super::growth::field(&sb, "generation")?);
            }
            require(
                generations
                    .first()
                    .zip(generations.last())
                    .is_some_and(|(old, new)| *old > 0 && new - old <= 1),
                "writer replicas disagree",
            )?;
            self.no_errors_counted(pool, layout, &a.fs_uuid, &root)?;
            require(
                mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
                "recovery mount changed",
            )?;
        }
        self.check_home_loss(pool, layout, &a.fs_uuid)
    }

    /// Verification is deliberately offline. The broker drains before
    /// acquiring Store. A failed barrier or stale replica
    /// must leave the open decision intact, even if both devices returned.
    fn verify_writer_epoch(&mut self, base: &Revision, observed: u64) -> Result<Revision> {
        let layout = self.verified_layout(&base.pool)?;
        self.verify_replicas(base, &layout, &layout.unverified_homes(), observed, None)?;
        let closed = self.persist_epoch_update(base, &layout, |next| {
            for home in layout.unverified_homes() {
                next.clear_writer_home(&home);
            }
        })?;
        require(
            cohort::offline_generation(&base.pool)? == observed,
            "loss during writer closure",
        )?;
        Ok(closed)
    }

    fn verify_replicas(
        &self,
        base: &Revision,
        layout: &Layout,
        durable: &BTreeSet<String>,
        observed: u64,
        growing: Option<&super::jobs::Job>,
    ) -> Result<()> {
        use super::linux::mounted;
        super::jobs::verify_layout(base, layout)?;
        require(!durable.is_empty(), "no complete writer cohort")?;
        for folder in layout.folders.iter().filter(|f| durable.contains(&f.area)) {
            require(
                super::linux::inactive(&folder.id)?,
                "folder still published",
            )?;
        }
        let growing_area = growing.and_then(growth_target_area);
        if growing.is_some() {
            require(
                growing_area.as_deref().is_some_and(|g| durable.contains(g)),
                "growth job does not match an active writer home",
            )?;
        }
        let mut verified = BTreeSet::new();
        for a in &layout.areas {
            if !durable.contains(&a.fs_uuid) {
                continue;
            }
            let root = activation::path(&base.pool, &a.fs_uuid);
            require(
                mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
                "verification requires offline read-only areas",
            )?;
            let job_for_area = if growing_area.as_deref() == Some(a.fs_uuid.as_str()) {
                growing
            } else {
                None
            };
            self.verify_home_offline(&base.pool, layout, &a.fs_uuid, job_for_area)?;
            verified.insert(a.fs_uuid.clone());
        }
        for ps in &layout.parity_sets {
            if !durable.contains(&ps.fs_uuid) {
                continue;
            }
            if activation::parity_unresolved_scrub(&self.journal, &base.pool, &ps.home_id) {
                super::parity::session::fence(&self.journal, &base.pool, ps)?;
                verified.insert(ps.fs_uuid.clone());
                continue;
            }
            super::parity::session::sync_readonly(&self.journal, &base.pool, ps)?;
            self.verify_home_offline(&base.pool, layout, &ps.fs_uuid, None)?;
            verified.insert(ps.fs_uuid.clone());
        }
        for fm in &layout.fast_mirrors {
            if !durable.contains(&fm.fs_uuid) {
                continue;
            }
            let root = super::ssd_tier::fast_mirror_mount_path(&base.pool, &fm.home_id);
            if mounted(&root, &fm.fs_uuid, 5)? && !activation::option(&root, "ro")? {
                super::linux::command("btrfs", &["filesystem", "sync", &root])?;
                super::linux::command("mount", &["-o", "remount,ro", &root])?;
            }
            self.verify_home_offline(&base.pool, layout, &fm.fs_uuid, None)?;
            verified.insert(fm.fs_uuid.clone());
        }
        require_all_durable_homes_verified(durable, &verified)?;
        require(
            cohort::pool_loss_version(&base.pool)? == observed,
            "loss during writer verification",
        )?;
        Ok(())
    }

    fn replay_writer_growth(&mut self, job: super::jobs::Job, observed: u64) -> Result<()> {
        let pool = job.pool.clone();
        let base = job
            .base
            .as_ref()
            .ok_or_else(|| invalid("missing growth base"))?;
        let area = growth_target_area(&job)
            .or_else(|| job.layout.writers_active.as_ref().map(|(_, a)| a.clone()))
            .ok_or_else(|| invalid("missing writer epoch"))?;
        let h = self.history(&pool)?;
        if h.decided_job(&job) {
            // Complete the already decided records. No filesystem mutation.
            return self.resume_linux(&pool);
        }
        require(
            h.settled() && h.tip() == Some(base),
            "unsettled growth history",
        )?;
        self.check_loss(&pool)?;
        super::readiness::detach_folders(&job.layout)?;
        self.verify_replicas(
            base,
            &job.layout,
            &job.layout.unverified_homes(),
            observed,
            Some(&job),
        )?;
        let home = job
            .layout
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("lost resize area"))?;
        let verified = activation::probe_growth(&pool, &job.layout, home, Some(&job))?;
        if job.interrupted_area() == Some(home) && growth::replay_area(&job) == Some(home) {
            require(
                cohort::offline_generation(&pool)? == observed && verified.status.writable,
                "loss before private resize",
            )?;
            self.check_loss(&pool)?;
            return self.drive_mounted(job);
        }
        let root = activation::path(&pool, &area);
        activation::isolated(&pool, &[&area], || {
            require(
                cohort::offline_generation(&pool)? == observed,
                "loss before private resize",
            )?;
            self.check_loss(&pool)?;
            verified.mount("rw,nodev,nosuid,noexec,subvolid=5", &root)?;
            growth::finish_split_resize(self, &job, &root)?;
            self.drive_writer_growth(job)?;
            super::linux::command("umount", &[&root])?;
            Ok(())
        })?;
        // Never publish the recovery mount. Verify the grown pair again
        // through the normal read-only startup path before closing.
        self.activate(&pool, false)?;
        Ok(())
    }
}

impl Store {
    /// At service start an open epoch is not a clean boot, even if the
    /// watcher never got to record the incident. Verify before remounting.
    pub fn activate_at_start(&mut self, pool: &str) -> Result<()> {
        if let Err(e) = super::returned::release_folder(&self.journal, pool) {
            tracing::warn!(pool,%e,"interrupted recovery still mounted");
        }
        self.journal.still()?;
        if let Err(e) = super::checksums::mark_sets(self, pool) {
            tracing::warn!(pool, %e, "saving doesn't get faster yet");
        }
        // Starting over would withdraw storage from under its owner.
        require(!super::pool_busy_for_others(pool), super::POOL_BUSY)?;
        if let Some(job) = self.pending_job(pool)? {
            super::topology::interrupted(&job);
        } else {
            super::topology::expect_copy(self, pool);
        }
        let result = self.recover_writers(pool);
        if let Err(e) = super::ssd_tier::FastMirrorCreateJob::resume_cancel(self, pool) {
            tracing::warn!(pool, %e, "Fast mirror cancellation deferred");
            activation::resume_later();
        }
        if let Err(e) = super::returned::finish_partial(self, pool) {
            tracing::warn!(pool,%e,"interrupted folder copy still private");
        }
        note_opened(&(pool.to_owned(), String::new()), &result);
        if result.is_err() {
            activation::isolate_pool(pool)?;
            if let Err(e) = self.open_for_review(pool) {
                tracing::warn!(pool, %e, "the old disk of a replacement can't be checked");
            }
        }
        result
    }

    /// Whether a folder is shared from a home that needs no verification.
    /// Starting the whole pool over would interrupt the people in there.
    pub(super) fn in_use(&self, pool: &str) -> Result<bool> {
        if !cohort::Cohort::lookup_all(pool).is_empty() {
            return Ok(true);
        }
        let Ok(layout) = self.verified_layout(pool) else {
            return Ok(false);
        };
        let unverified = layout.unverified_homes();
        for home in layout.homes().filter(|home| !unverified.contains(*home)) {
            if super::readiness::any_shared(&layout, home)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn recover_writers(&mut self, pool: &str) -> Result<()> {
        // A service crash can leave readiness units and subvolume mounts
        // alive. Even a failed reconciliation must not reuse those exports.
        self.give_up_area(pool)?;
        let observed = cohort::offline_generation(pool);
        let stopped = super::readiness::stop_pool(pool);
        super::damage::load(&self.journal, pool)?;
        if let Ok(layout) = self.verified_layout(pool) {
            super::damage::record(&self.journal, pool, &layout)?;
            for fm in &layout.fast_mirrors {
                if let Err(e) = super::ssd_tier::stop_leftover_check(pool, fm) {
                    tracing::warn!(pool, home = %fm.home_id, %e, "check of an earlier run not stopped");
                }
            }
        }
        let h = self.history(pool)?;
        if h.head.is_none()
            && !h.destroyed
            && h.origin.is_none()
            && h.settled()
            && self.journal.exists(&format!("pools/{pool}/geometry"))?
        {
            stopped?;
            let (_, members) = self.initial_geometry(pool)?;
            return super::crypto::open_members(&self.journal, pool, &members);
        }
        if stopped.is_ok() && self.pending_job(pool)?.is_none() && self.check_loss(pool).is_ok() {
            // A missing disk is reported by the activation itself.
            let _ = self.unmount_readonly(pool);
        }
        if stopped.is_ok()
            && observed.is_ok()
            && let Ok(Some(loss)) = self.growth_loss(pool)
        {
            self.review_growth(pool, loss);
        }
        if h.head.is_some()
            && let Some(job) = self.pending_job(pool)?
            && job.base.as_ref() != h.tip()
            && growth::replay_area(&job).is_some()
        {
            self.follow_decision(pool)?;
        }
        self.activate(pool, false)?;
        stopped?;
        let observed = observed?;
        if let Some(job) = self.pending_job(pool)?
            && job.operation == SmartOperation::SmartPoolGrow
            && !job.layout.active_writer_home_ids().is_empty()
        {
            let edited = |area: String| job.layout.writer_epoch_for(&area).is_some();
            if growth_target_area(&job).is_none_or(edited) {
                self.replay_writer_growth(job, observed)?;
            } else {
                self.resume_linux(pool)?;
            }
        }
        let mut unfinished = None;
        if let Some(job) = self.pending_job(pool)? {
            if job.operation == SmartOperation::SmartPoolAreaCreate {
                // The new home has no writers yet.
                self.resume_linux(pool)?;
            } else if super::folders::additive(&job) {
                if self.history(pool)?.decided_job(&job) {
                    self.resume_linux(pool)?;
                } else {
                    // Its home has to be verified before anything can be
                    // written there, so the change is dropped, not repeated.
                    self.discard_job(&job)?;
                    unfinished = Some(job);
                }
            }
        }
        if let super::Assembly::Ready { revision, layout } = self.reconcile(pool)?
            && !layout.unverified_homes().is_empty()
            // The pool is opened again once those were read.
            && !(layout.fast_mirrors.iter())
                .any(|fm| super::checksums::read_already(pool, &fm.home_id) == Some(false))
        {
            super::readiness::detach_folders(&layout)?;
            self.verify_writer_epoch(&revision, observed)?;
            self.remount_verified(pool, &layout, &layout.unverified_homes())?;
        }
        if let Some(job) = unfinished
            && let Err(e) = self.discard(&job)
        {
            tracing::warn!(pool, %e, "unfinished subvolume left behind");
        }
        Ok(())
    }

    /// Replace the read-only mounts these homes were verified on.
    fn remount_verified(
        &mut self,
        pool: &str,
        layout: &Layout,
        durable: &BTreeSet<String>,
    ) -> Result<()> {
        {
            for a in &layout.areas {
                if !durable.contains(&a.fs_uuid) {
                    continue;
                }
                let root = activation::path(pool, &a.fs_uuid);
                require(
                    super::linux::mounted(&root, &a.fs_uuid, 5)?
                        && activation::option(&root, "ro")?,
                    "recovery mount changed",
                )?;
                super::linux::command("umount", &[&root])?;
            }
            for ps in &layout.parity_sets {
                if durable.contains(&ps.fs_uuid) {
                    if activation::parity_unresolved_scrub(&self.journal, pool, &ps.home_id) {
                        continue;
                    }
                    super::parity::session::reopen(&self.journal, pool, ps)?;
                }
            }
            for fm in &layout.fast_mirrors {
                if durable.contains(&fm.fs_uuid) {
                    let root = super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id);
                    if super::linux::mounted(&root, &fm.fs_uuid, 5)?
                        && activation::option(&root, "ro")?
                    {
                        super::linux::command("mount", &["-o", "remount,rw", &root])?;
                    }
                }
            }
            self.activate(pool, false)?;
        }
        Ok(())
    }

    pub(super) fn editing_hold(
        &self,
        pool: &str,
        layout: &Layout,
        folder: &Folder,
        editors: usize,
    ) -> Option<EditingHold> {
        if folder.retained_until.is_none()
            && (layout.parity_sets.iter().map(|p| (&p.fs_uuid, &p.home_id)))
                .chain(layout.fast_mirrors.iter().map(|f| (&f.fs_uuid, &f.home_id)))
                .any(|(area, home)| {
                    *area == folder.area && super::checksums::waits(pool, Some(home))
                })
        {
            return Some(EditingHold::Rereading);
        }
        if folder.retained_until.is_none()
            && !layout.home_readable(&folder.area, |m| layout.lost(m))
            && !self.shows_source(pool, layout, &folder.area)
        {
            return Some(EditingHold::Unreadable);
        }
        if folder.retained_until.is_none()
            && layout.parity_sets.iter().any(|set| {
                set.fs_uuid == folder.area && super::parity::session::cut_off(pool, &set.home_id)
            })
        {
            return Some(EditingHold::CutOff);
        }
        if folder.retained_until.is_some()
            || editors > 0
            || !folder.grants.iter().any(|g| g.edit == Some(true))
        {
            return None;
        }
        if opening(pool, Some(&folder.area)) {
            return Some(EditingHold::Opening);
        }
        if layout.local.damaged.contains(&folder.area) {
            let itself = super::damage::checks_itself(&self.journal, pool, layout, &folder.area);
            // The automatic check waits for every leg of an ordinary folder.
            if matches!(itself, Ok(true))
                && layout.areas.iter().any(|a| {
                    a.fs_uuid == folder.area
                        && layout
                            .retired
                            .iter()
                            .any(|m| a.legs.contains(&m.records_guid))
                })
            {
                return Some(EditingHold::MissingCopy);
            }
            return Some(if itself.unwrap_or(false) || super::pool_busy(pool) {
                EditingHold::Checking
            } else {
                EditingHold::CheckFailed
            });
        }
        if layout.home_closed(&folder.area) {
            return Some(match self.returned_to(pool, layout, &folder.area) {
                Some(Returned::Different) => EditingHold::DiskChanged,
                Some(Returned::Unreliable) => EditingHold::DiskUnreliable,
                None if layout.home_uses(&folder.area, |m| layout.local.missing.contains(m)) => {
                    EditingHold::DiskMissing
                }
                None => EditingHold::NeedsRepair,
            });
        }
        if self
            .being_repaired(pool, layout, &folder.area)
            .unwrap_or(false)
        {
            return Some(EditingHold::Checking);
        }
        if super::disk_move::moves(self, pool, &folder.area) {
            return Some(EditingHold::Moving);
        }
        if awaits_check(pool, layout, &folder.area) {
            return Some(EditingHold::Checking);
        }
        let overdue = attempts().iter().any(|((p, area), a)| {
            p == pool
                && (area.is_empty() || *area == folder.area)
                && a.since.elapsed() >= Duration::from_secs(180)
        });
        let failures = attempts()
            .iter()
            .filter(|((p, area), _)| p == pool && (area.is_empty() || *area == folder.area))
            .map(|(_, attempt)| attempt.failures)
            .max()
            .unwrap_or_default();
        let parity = layout.parity_sets.iter().any(|p| p.fs_uuid == folder.area);
        Some(if reopening(pool, &folder.area) {
            if overdue || failures >= 3 {
                EditingHold::OpenFailed
            } else {
                EditingHold::Reopening
            }
        } else if failures > 1 && parity && layout.home_degraded(&folder.area) {
            // Parity that wasn't closed cleanly can't be checked without the disk.
            EditingHold::NeedsRepair
        } else if failures >= 3 || overdue {
            EditingHold::OpenFailed
        } else if failures > 0 {
            EditingHold::Reopening
        } else {
            EditingHold::Checking
        })
    }

    /// Whether every home that should be open is, so that nothing is due again.
    pub(super) fn settled_shares(&self, pool: &str) -> bool {
        super::readiness::editing_available()
            && !super::pool_held(pool)
            && !super::access::Changing::active(pool)
            && !attempts().keys().any(|(p, _)| p == pool)
            && matches!(
                super::parity::rebuild::pending(&self.journal, pool),
                Ok(None)
            )
            && self.verified_layout(pool).is_ok_and(|l| {
                !l.homes().any(|home| l.home_closed(home))
                    && self.all_served(pool, &l).unwrap_or(false)
            })
    }

    /// A disk repair keeps this home closed and opens it by itself at its end.
    fn being_repaired(&self, pool: &str, layout: &Layout, area: &str) -> Result<bool> {
        use super::parity::rebuild;
        Ok(
            rebuild::current(&self.journal, pool, layout)?.is_some_and(|job| job.unattended())
                && rebuild::blocks(&self.journal, pool, layout, area)?,
        )
    }

    /// Who may edit is recorded with each folder. Open the writers of every
    /// home that needs them once its disks have been verified. A home that
    /// fails stays read-only without holding up the others.
    pub(super) fn reopen_writers(
        &mut self,
        pool: &str,
        enabled: &BTreeMap<String, String>,
    ) -> Result<(Revision, Box<Layout>)> {
        if cohort::Cohort::lookup_all(pool).is_empty()
            && (!super::pool_busy(pool) || super::disk_move::running(pool))
            && !super::checksums::waits(pool, None)
            && let super::Assembly::Ready { layout, .. } = self.reconcile(pool)?
            && (opening(pool, Some(""))
                || !layout.unverified_homes().is_empty() && !self.in_use(pool)?
                || self.ready(pool).is_err_and(|e| !super::parity::pending(&e)))
        {
            let key = (pool.to_owned(), String::new());
            if due(&key) {
                let verified = self.activate_at_start(pool);
                settled(key, verified.is_err());
                verified?;
            }
        }
        let (revision, layout) = self.ready(pool)?;
        if cohort::Cohort::lookup_all(pool)
            .iter()
            .any(|c| c.head().is_ok_and(|head| head != revision))
            && let Err(e) = super::readiness::catch_up_writers(&revision, &layout)
        {
            tracing::warn!(pool, %e, "open folders not moved to the latest record");
        }
        if !super::readiness::editing_available()
            || super::pool_held(pool)
            || (!layout.unverified_homes().is_empty() && !self.in_use(pool)?)
        {
            return Ok((revision, layout));
        }
        for area in layout.unverified_homes() {
            let key = (pool.to_owned(), area.clone());
            if cohort::Cohort::lookup_home(pool, &area).is_none()
                && !super::disk_move::moves(self, pool, &area)
                && (!super::pool_busy(pool) || super::disk_move::running(pool))
                && due(&key)
            {
                let verified = self.verify_returned(pool, &area);
                if let Err(e) = &verified {
                    tracing::warn!(pool, %area, %e, "storage not verified");
                }
                settled(key, verified.is_err());
            }
        }
        for a in &layout.areas {
            let area = &a.fs_uuid;
            let key = (pool.to_owned(), area.clone());
            let dir = activation::path(pool, area);
            if layout.home_closed(area)
                || layout.unverified_homes().contains(area)
                || super::disk_move::moves(self, pool, area)
                || !super::linux::mounted(&dir, area, 5)?
                || !activation::option(&dir, "ro")?
            {
                note_opened(&key, &Ok(()));
                continue;
            }
            if cohort::Cohort::lookup_home(pool, area).is_some()
                || super::pool_busy(pool)
                || !due(&key)
            {
                continue;
            }
            let opened = self.open_left(pool, &layout, area);
            note_opened(&key, &opened);
            if let Err(e) = &opened {
                tracing::warn!(pool, %area, %e, "storage stays read-only");
            }
            settled(key, opened.is_err());
        }
        for fm in &layout.fast_mirrors {
            let area = &fm.fs_uuid;
            let key = (pool.to_owned(), area.clone());
            if layout.home_closed(area)
                || layout.unverified_homes().contains(area)
                || !super::ssd_tier::left_readonly(pool, fm, &self.journal).unwrap_or(false)
            {
                note_opened(&key, &Ok(()));
                continue;
            }
            if cohort::Cohort::lookup_home(pool, area).is_some()
                || super::pool_busy(pool)
                || !due(&key)
            {
                continue;
            }
            let opened = self.open_left_mirror(pool, &layout, fm);
            note_opened(&key, &opened);
            if let Err(e) = &opened {
                tracing::warn!(pool, %area, %e, "a Fast mirror stays read-only");
            }
            settled(key, opened.is_err());
        }
        if layout.unverified_homes().is_empty() {
            let mut waiting = in_the_way();
            if !waiting.iter().any(|(p, a)| p == pool && !a.is_empty()) {
                waiting.remove(&(pool.to_owned(), String::new()));
            }
        }
        let wanted = {
            let issued = self.issued_filter()?;
            editable_homes(&layout, |folder, g| {
                enabled.get(&g.account_uid) == Some(&g.name_at_grant) && issued(folder, g)
            })
        };
        for (area, folders) in wanted {
            let key = (pool.to_owned(), area.clone());
            if layout.home_closed(&area)
                || awaits_check(pool, &layout, &area)
                || super::disk_move::moves(self, pool, &area)
                || self.being_repaired(pool, &layout, &area)?
            {
                // What failed before does not count once that is over.
                settled(key, false);
                continue;
            }
            if !due(&key) {
                continue;
            }
            let opened = self.reopen_home(pool, &area, &folders);
            record_reopen(key.clone(), &opened);
            if let Err(e) = &opened {
                tracing::warn!(pool, %area, %e, "editing not reopened");
                note_shared(&key, e);
            }
        }
        self.ready(pool)
    }

    /// Mount a home again that a failed start left read-only.
    fn open_left(&mut self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        self.journal.still()?;
        let dir = activation::path(pool, area);
        super::damage::refuse(&self.journal, pool, &dir, area)?;
        super::readiness::stop_area_folders(pool, area)?;
        super::readiness::detach_area_folders(layout, area)?;
        super::linux::command("umount", &[&dir])?;
        self.activate(pool, false)?;
        require(activation::option(&dir, "rw")?, "still read-only")
    }

    /// Opens a Fast mirror for saving that was only shown. If that fails, its
    /// files can still be read.
    fn open_left_mirror(
        &mut self,
        pool: &str,
        layout: &Layout,
        fm: &super::ssd_tier::FastMirrorRecord,
    ) -> Result<()> {
        self.journal.still()?;
        let dir = super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id);
        super::damage::refuse(&self.journal, pool, &dir, &fm.fs_uuid)?;
        super::absence::release(pool, layout, &fm.fs_uuid)?;
        let opened = self
            .activate(pool, false)
            .and_then(|_| require(activation::option(&dir, "rw")?, "still read-only"));
        if opened.is_err() {
            super::ssd_tier::hold_fast_mirror(pool, fm, &layout.members, &self.journal)?;
        }
        opened
    }

    /// Verify one home that nobody has written to since its epoch was left open,
    /// while the others stay in use.
    pub(super) fn verify_returned(&mut self, pool: &str, area: &str) -> Result<()> {
        self.journal.still()?;
        let (revision, layout) = self.ready(pool)?;
        super::readiness::stop_area_folders(pool, area)?;
        super::readiness::detach_area_folders(&layout, area)?;
        let observed = cohort::pool_loss_version(pool)?;
        let homes = BTreeSet::from([area.to_owned()]);
        self.verify_replicas(&revision, &layout, &homes, observed, None)?;
        let closed = self.persist_epoch_update(&revision, &layout, |next| {
            next.clear_writer_home(area);
        })?;
        if closed != revision {
            let next = self.verified_layout(pool)?;
            super::readiness::catch_up_writers(&closed, &next)?;
        }
        self.remount_verified(pool, &layout, &homes)
    }

    pub(super) fn close_home_folders(&mut self, pool: &str, area: &str) -> Result<()> {
        self.close_folders(pool, || super::readiness::stop_area_folders(pool, area))?;
        require(!super::pool_busy_for_others(pool), CHANGED_MEANWHILE)
    }

    /// Samba closes a folder only once the saves in it are over, and those can
    /// be waiting for Store. So can one in any other folder, as a single Samba
    /// process serves all that a client uses.
    pub(super) fn close_folders(
        &mut self,
        pool: &str,
        close: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let before = self.history(pool)?.tip().cloned();
        self.unlocked(|_| close())?;
        require(
            self.history(pool)?.tip() == before.as_ref(),
            CHANGED_MEANWHILE,
        )
    }

    fn reopen_home(&mut self, pool: &str, area: &str, folders: &[String]) -> Result<()> {
        use cohort::Cohort;
        let live = Cohort::lookup_home(pool, area);
        if let Some(c) = &live
            && !c.admitting()
        {
            self.close_home_folders(pool, area)?;
            c.retire(self)?;
        }
        let cohort = match live.filter(|c| c.admitting()) {
            Some(c) => c,
            None => {
                self.journal.still()?;
                let (revision, layout) = self.ready(pool)?;
                // A check on another home can keep verify_returned from
                // closing this epoch. Let it try again without a backoff.
                if layout.writer_epoch_for(area).is_some() {
                    return Ok(());
                }
                require(
                    home_eligible(self, pool, &layout, area),
                    "home not eligible for editing",
                )?;
                let budget::Preparation::Ready(head) = self.prepare_writers(
                    &revision,
                    area,
                    budget::Charge {
                        data: 0,
                        metadata: 4 << 20,
                        allocate: false,
                        // Files in a full home can only be deleted once it is open.
                        deletes: true,
                    },
                    0, // As on first publication, grow for actual edits.
                    &Default::default(),
                )?
                else {
                    return Err(invalid("insufficient initial writer headroom"));
                };
                self.begin_writers(&head, area)?
            }
        };
        // Already open siblings have nothing to close. Letting go of Store
        // here used to race cache removal even on an unrelated home.
        if folders.iter().all(|id| cohort.permits_folder(id)) {
            return cohort.validate(self).map(drop);
        }
        // They are shared to look at until now.
        let changing = super::access::Changing::active(pool);
        self.close_folders(pool, || {
            folders
                .iter()
                .filter(|id| !cohort.permits_folder(id))
                .try_for_each(|id| super::readiness::stop(id))
        })?;
        require(
            changing || !super::access::Changing::active(pool),
            CHANGED_MEANWHILE,
        )?;
        let layout = cohort.validate(self)?;
        let mut result = Ok(());
        for folder in layout.folders.iter().filter(|f| folders.contains(&f.id)) {
            if cohort.permits_folder(&folder.id) {
                continue;
            }
            self.journal.still()?;
            super::readiness::stop(&folder.id)?;
            if let Err(e) = cohort.prepare_folder(self, folder) {
                tracing::warn!(pool, folder = %folder.id, %e, "folder stays read-only");
                result = Err(e);
            }
        }
        result
    }
}

pub(super) fn awaits_check(pool: &str, layout: &Layout, area: &str) -> bool {
    super::home_checking(pool, layout, area)
        // Without one of its disks a set can't be checked.
        || !layout.home_degraded(area)
            && layout.parity_sets.iter().any(|set| {
                set.fs_uuid == area && super::parity::session::awaits_check(pool, &set.home_id)
            })
}

/// Folders with at least one editor who still has access, by home.
fn editable_homes(
    layout: &Layout,
    permitted: impl Fn(&str, &SmartGrant) -> bool,
) -> BTreeMap<String, Vec<String>> {
    let mut homes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
        if f.grants
            .iter()
            .any(|g| g.edit == Some(true) && permitted(&f.id, g))
        {
            homes.entry(f.area.clone()).or_default().push(f.id.clone());
        }
    }
    homes
}

/// Resolve a cleanup record through durable membership, independent of
/// whether the share is still exported or the original login still exists.
pub(crate) fn cleanup_restore(
    id: &str,
    volume: &str,
    clean: impl FnOnce(std::os::fd::OwnedFd, &dyn Fn(&[&std::fs::File]) -> Result<()>) -> Result<bool>,
) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let mount = super::super::inventory::SMART
        .get()
        .ok_or_else(|| invalid("Smart storage unavailable"))?;
    let store = Store::open_wait(mount.clone(), Duration::from_secs(3))?;
    for pool in store.enrolled_pools()? {
        let Ok(layout) = store.verified_layout(&pool) else {
            continue;
        };
        let Some(folder) = layout
            .folders
            .iter()
            .find(|f| f.id == id && f.subvolume_uuid == volume && f.retained_until.is_none())
        else {
            continue;
        };
        return cohort::cleanup_turn(&store, &pool, &layout, folder, || {
            let root = super::audit::root_in_layout(&pool, Some(&layout), folder)?;
            let admit = |entries: &[&std::fs::File]| {
                let mut displaced = entries.len() as u64;
                for file in entries {
                    let info = file.metadata().map_err(super::unavailable)?;
                    if info.is_file() {
                        displaced = displaced
                            .checked_add(extents::paths(file, info.ino())?)
                            .ok_or_else(|| invalid("cleanup extent overflow"))?;
                    }
                }
                let charge = budget::deletion(entries.len(), displaced)?;
                require(
                    budget::checked_assess(
                        &store,
                        &pool,
                        &layout,
                        &folder.area,
                        charge,
                        0,
                        &BTreeMap::new(),
                    )? == Capacity::Ready,
                    "insufficient cleanup metadata",
                )
            };
            clean(root.into(), &admit)
        });
    }
    Err(invalid("restore folder unavailable"))
}
