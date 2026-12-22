//! Exclusive per-pool writer admission. No client chooses a device or job.
pub mod admission;
pub mod budget;
pub mod channel;
pub mod cohort;
pub(super) mod extents;
pub mod package;
pub(super) mod priority;
pub mod request;
use super::{Area, Folder, Layout, Result, Revision, Store, activation, growth, invalid, require};
use enzimos_server_protocol::{SmartGrant, SmartOperation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RenewalReason {
    UncleanRestart,
    MemberLoss,
    Quarantine,
    AccessChanged,
    PoolChanged,
}

impl RenewalReason {
    fn rank(self) -> u8 {
        match self {
            Self::Quarantine => 4,
            Self::MemberLoss => 3,
            Self::UncleanRestart => 2,
            Self::AccessChanged => 1,
            Self::PoolChanged => 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum WriterResume {
    Clean {
        revision: Box<Revision>,
        #[serde(default)]
        area: String,
        #[serde(default)]
        folders: BTreeSet<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        homes: BTreeMap<String, BTreeSet<String>>,
        grant_epoch: u64,
    },
    RenewalRequired {
        reason: RenewalReason,
    },
}

fn clean_homes(
    area: &str,
    folders: &BTreeSet<String>,
    homes: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    if !homes.is_empty() {
        homes.clone()
    } else if !area.is_empty() {
        BTreeMap::from([(area.to_owned(), folders.clone())])
    } else {
        BTreeMap::new()
    }
}

fn resume_path(pool: &str) -> String {
    format!("pools/{pool}/writer-resume")
}

pub(super) fn read_resume(j: &super::journal::Journal, pool: &str) -> Result<Option<WriterResume>> {
    let path = resume_path(pool);
    if !j.exists(&path)? {
        return Ok(None);
    }
    j.single(&path).map(Some)
}

pub(super) fn record_renewal(
    j: &super::journal::Journal,
    pool: &str,
    reason: RenewalReason,
    preserve_higher: bool,
) -> Result<()> {
    if preserve_higher
        && let Ok(Some(WriterResume::RenewalRequired { reason: existing })) = read_resume(j, pool)
        && existing.rank() >= reason.rank()
    {
        return Ok(());
    }
    j.replace(
        &resume_path(pool),
        &WriterResume::RenewalRequired { reason },
    )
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

pub fn is_unsafe_single_area(area: &Area) -> bool {
    area.legs.len() == 1
        && area
            .policy
            .as_ref()
            .is_some_and(|p| matches!(p.recipe, super::policy::Recipe::Single))
}

pub fn eligible(layout: &Layout, area: &Area) -> bool {
    let cache = cache_attachment_for_home(layout, &area.fs_uuid);
    let n = area.legs.len();
    if n == 1 {
        if !is_unsafe_single_area(area)
            || cache.is_some_and(|ca| {
                !matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::Attached { .. }
                        | super::ssd_tier::CacheOwnership::Bypassed { .. }
                )
            })
        {
            return false;
        }
    } else if cache.is_some() || super::health::profiles(area.preset, n).is_err() {
        return false;
    }
    let distinct_legs: BTreeSet<&str> = area.legs.iter().map(String::as_str).collect();
    distinct_legs.len() == n
        && area.devices.len() == n
        && area.devices.values().map(|d| d.bytes).min()
            == area.devices.values().map(|d| d.bytes).max()
        && area.legs.iter().all(|id| {
            area.devices.contains_key(id) && layout.members.iter().any(|m| m.records_guid == *id)
        })
        && !activation::degraded(layout)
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
            .is_some_and(|ps| {
                ps.state == super::records::ParitySetState::Ready
                    && cache_attachment_for_home(layout, fs_uuid).is_none_or(|ca| {
                        matches!(
                            ca.ownership,
                            super::ssd_tier::CacheOwnership::Attached { .. }
                                | super::ssd_tier::CacheOwnership::Bypassed { .. }
                        )
                    })
            }),
        Some(WriterHome::FastMirror { home_id, .. }) => {
            layout.fast_mirrors.iter().any(|f| f.home_id == home_id)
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
                .filter(|m| a.legs.contains(&m.records_guid))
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

impl Store {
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

    fn extend_home(
        &mut self,
        base: &Revision,
        area: &str,
        delta: u64,
        held_extents: &BTreeMap<String, u64>,
        l: &Layout,
    ) -> Result<Revision> {
        let pool = &base.pool;
        activation::writable(pool, l)?;
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("missing writer home"))?;
        require(
            eligible(l, a) && is_growable_area(a),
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
            let steps = growth::exact_steps(pool, l, a, delta, held_extents)?;
            let digest = super::records::digest(&super::records::encode(&(base, &steps))?);
            let job = self.begin_job(base, l, SmartOperation::SmartPoolGrow, &digest, steps)?;
            (job, delta)
        };
        if l.writers_active.is_some() {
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
        self.check_loss(&base.pool)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(super::RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let mut next = layout.clone();
        mutate(&mut next);
        let digest = super::records::digest(&super::records::encode(&(
            base,
            &next.writers_active,
            &next.active_writer_homes,
        ))?);
        let revision = self.commit(
            &base.pool,
            Some(base),
            SmartOperation::SmartPoolJobControl,
            &digest,
            &next,
            &disks,
        )?;
        for disk in &disks {
            disk.sync()?;
        }
        drop(disks);
        // Re-open by identity and require every member's decided body,
        // not just a successful local journal append.
        let observed = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(&revision, &observed)?;
        require(*observed == next, "writer epoch readback differs")?;
        self.check_loss(&base.pool)?;
        Ok(revision)
    }

    pub(super) fn persist_epoch(
        &mut self,
        base: &Revision,
        layout: &Layout,
        active: Option<(String, String)>,
    ) -> Result<Revision> {
        self.persist_epoch_update(base, layout, |next| {
            next.clear_all_writers();
            if let Some((epoch, area)) = active {
                next.set_writer_home(area, epoch);
            }
        })
    }

    /// The caller holds exclusive admission. Do not dispatch even a CREATE
    /// disposition until this returns a fresh, fully witnessed revision.
    pub fn open_writer_epoch(
        &mut self,
        base: &Revision,
        area: &str,
    ) -> Result<(Revision, Option<CarriedClean>)> {
        let layout = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(base, &layout)?;
        require(
            layout.writer_epoch_for(area).is_none(),
            "writer reconciliation required",
        )?;
        match WriterHome::resolve(&layout, area) {
            Some(WriterHome::ParitySet { home_id, .. }) => {
                let ps = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .ok_or_else(|| invalid("missing parity writer home"))?;
                super::parity::validate_parity_for_smb(self, &base.pool, &layout, ps)?;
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
                activation::writable(&base.pool, &layout)?;
                let home = layout
                    .areas
                    .iter()
                    .find(|a| a.fs_uuid == area)
                    .ok_or_else(|| invalid("missing writer home"))?;
                require(eligible(&layout, home), "unqualified writer layout")?;
                if let Some(ca) = cache_attachment_for_home(&layout, area)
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
                    super::ssd_tier::validate_cache_for_smb(&base.pool, ca, &origin_lv, &root)?;
                } else {
                    let live = activation::probe(&base.pool, &layout, home)?;
                    require(
                        live.status.writable && live.bindings == home.devices,
                        "unverified writer legs",
                    )?;
                }
            }
            None => return Err(invalid("missing writer home")),
        }
        // Only carry a clean-close marker forward across this epoch open if its
        // revision matches `base` exactly; otherwise fail closed to
        // RenewalRequired. Leave RenewalRequired on disk here and return the
        // carried Clean payload to begin_writers, which writes Clean{next_rev}
        // only after validation, unchanged_home, advance_writers and registry
        // insertion all succeed.
        let carried_clean =
            carry_clean_resume_for_epoch_open(self.writer_resume(&base.pool)?, base);
        record_renewal(
            &self.journal,
            &base.pool,
            RenewalReason::UncleanRestart,
            false,
        )?;
        let epoch = super::nonce()?;
        let area_owned = area.to_owned();
        let next_rev = self.persist_epoch_update(base, &layout, move |next| {
            next.set_writer_home(area_owned, epoch);
        })?;
        Ok((next_rev, carried_clean))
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
            require(!activation::degraded(&layout), "pool degraded")?;
        }
        for folder in layout.folders.iter().filter(|f| f.area == area) {
            require(
                super::linux::inactive(&folder.id)?,
                "folder in retiring home still published",
            )?;
        }
        let root = home_mount_path(&base.pool, &layout, area)?;
        if let Some(ps) = layout.parity_sets.iter().find(|ps| ps.fs_uuid == area) {
            super::parity::session::sync_readonly(&self.journal, &base.pool, ps)?;
        } else {
            require(mounted(&root, area, 5)?, "retiring home unmounted")?;
            command("btrfs", &["filesystem", "sync", &root])?;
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
        use super::linux::{command, mounted};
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
                super::ssd_tier::validate_cache_for_smb(pool, ca, &origin_lv, &root)?;
                command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
                require(
                    super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &root])?),
                    "cached area writer verification incomplete",
                )?;
                self.check_loss(pool)?;
                Ok(())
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
                super::parity::validate_parity_for_smb(self, pool, layout, ps)?;
                super::parity::session::validate(&self.journal, pool, ps, || {
                    require(
                        mounted(&root, fs_uuid, 5)? && activation::option(&root, "ro")?,
                        "parity offline verification requires read-only mount",
                    )?;
                    command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
                    require(
                        super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &root])?),
                        "parity writer verification incomplete",
                    )?;
                    self.check_loss(pool)
                })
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
                super::ssd_tier::validate_fast_mirror_for_smb(pool, fm, &self.journal)?;
                command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
                require(
                    super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &root])?),
                    "FastMirror writer verification incomplete",
                )?;
                Ok(())
            }
        }
    }

    /// Verify a single offline read-only writer home's replicas (backing device, probe,
    /// equal superblock generation, log_root == 0, device stats == 0, read-only btrfs scrub).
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
        let checkpoint = || -> Result<(u64, String)> {
            let live = activation::probe(pool, layout, a)?;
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
                require(seen.len() == a.legs.len(), "incomplete growth ledger")?;
            }
            let mut generation = None;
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
                let g = super::growth::field(&sb, "generation")?;
                require(
                    g > 0 && generation.replace(g).is_none_or(|old| old == g),
                    "writer replicas disagree",
                )?;
                require(
                    super::growth::field(&sb, "log_root")? == 0,
                    "pending log requires offline recovery",
                )?;
            }
            command("btrfs", &["device", "stats", "-c", &root])?;
            let mount_id = command("findmnt", &["-rn", "-o", "ID", "--mountpoint", &root])?;
            require(
                mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
                "recovery mount changed",
            )?;
            Ok((
                generation.ok_or_else(|| invalid("missing writer generation"))?,
                mount_id,
            ))
        };
        let before = checkpoint()?;
        super::pause("writer-verify");
        command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
        require(
            super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &root])?),
            "writer verification incomplete",
        )?;
        require(
            checkpoint()? == before,
            "writer checkpoint changed during verification",
        )?;
        self.check_loss(pool)?;
        Ok(())
    }

    /// Verification is deliberately offline. The broker drains before
    /// acquiring Store. A failed barrier, stale replica or ambiguous scrub
    /// must leave the open decision intact, even if both devices returned.
    fn verify_writer_epoch(&mut self, base: &Revision, observed: u64) -> Result<Revision> {
        let layout = self.verified_layout(&base.pool)?;
        self.verify_replicas(base, &layout, observed, None)?;
        let closed = self.persist_epoch(base, &layout, None)?;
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
        observed: u64,
        growing: Option<&super::jobs::Job>,
    ) -> Result<()> {
        use super::linux::mounted;
        super::jobs::verify_layout(base, layout)?;
        let durable = layout.active_writer_home_ids();
        require(
            !durable.is_empty() && !activation::degraded(layout),
            "no complete writer cohort",
        )?;
        for folder in &layout.folders {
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
        require_all_durable_homes_verified(&durable, &verified)?;
        require(
            cohort::offline_generation(&base.pool)? == observed,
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
        self.verify_replicas(base, &job.layout, observed, Some(&job))?;
        let home = job
            .layout
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("lost resize area"))?;
        let verified = activation::probe(&pool, &job.layout, home)?;
        let root = activation::path(&pool, &area);
        activation::isolated(&pool, &[&area], || {
            require(
                cohort::offline_generation(&pool)? == observed,
                "loss before private resize",
            )?;
            self.check_loss(&pool)?;
            verified.mount("rw,nodev,nosuid,noexec,subvolid=5", &root)?;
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
        let result = self.recover_writers(pool);
        if result.is_err() {
            activation::isolate_pool(pool, Some(&self.journal))?;
        }
        result
    }

    fn recover_writers(&mut self, pool: &str) -> Result<()> {
        // A service crash can leave readiness units and subvolume mounts
        // alive. Even a failed reconciliation must not reuse those exports.
        let observed = cohort::offline_generation(pool);
        let stopped = super::readiness::stop_pool(pool);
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
        self.activate(pool, false)?;
        stopped?;
        let observed = observed?;
        if let Some(job) = self.pending_job(pool)?
            && job.operation == SmartOperation::SmartPoolGrow
            && !job.layout.active_writer_home_ids().is_empty()
        {
            self.replay_writer_growth(job, observed)?;
        }
        if let super::Assembly::Ready { revision, layout } = self.reconcile(pool)?
            && !layout.active_writer_home_ids().is_empty()
        {
            super::readiness::detach_folders(&layout)?;
            self.verify_writer_epoch(&revision, observed)?;
            record_renewal(&self.journal, pool, RenewalReason::UncleanRestart, true)?;
            let durable = layout.active_writer_home_ids();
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

    pub(super) fn record_writer_resume(&self, pool: &str, state: &WriterResume) -> Result<()> {
        self.journal.replace(&resume_path(pool), state)
    }

    pub(super) fn writer_resume(&self, pool: &str) -> Result<Option<WriterResume>> {
        read_resume(&self.journal, pool)
    }

    pub(super) fn renewal_reason(
        &self,
        pool: &str,
        revision: &Revision,
        layout: &Layout,
        folder: &Folder,
        published: Option<&(Vec<String>, Vec<String>)>,
        issued_grants: &[&SmartGrant],
    ) -> Option<RenewalReason> {
        if folder.retained_until.is_some()
            || !folder.grants.iter().any(|g| g.edit == Some(true))
            || published.is_some_and(|(_, editors)| !editors.is_empty())
        {
            return None;
        }
        if self.loss_epoch(pool).ok().flatten().is_some() || activation::degraded(layout) {
            return Some(RenewalReason::MemberLoss);
        }
        let all_editors_issued = folder
            .grants
            .iter()
            .filter(|g| g.edit == Some(true))
            .all(|g| {
                issued_grants.contains(&g)
                    && published.is_none_or(|(users, _)| users.contains(&g.name_at_grant))
            });
        match self.writer_resume(pool).ok().flatten() {
            Some(WriterResume::RenewalRequired { reason }) => Some(reason),
            Some(WriterResume::Clean {
                revision: clean_rev,
                area,
                folders,
                homes,
                grant_epoch,
            }) => {
                let allowed = clean_homes(&area, &folders, &homes);
                if *clean_rev != *revision
                    || !allowed
                        .get(&folder.area)
                        .is_some_and(|fs| fs.contains(&folder.id))
                {
                    Some(RenewalReason::PoolChanged)
                } else if self.grant_epoch().ok() != Some(grant_epoch) || !all_editors_issued {
                    Some(RenewalReason::AccessChanged)
                } else {
                    None
                }
            }
            None => {
                if layout.writers_active.is_some() {
                    Some(RenewalReason::UncleanRestart)
                } else if !all_editors_issued {
                    Some(RenewalReason::AccessChanged)
                } else {
                    Some(RenewalReason::UncleanRestart)
                }
            }
        }
    }

    /// Automatically resume editing after a clean shutdown when the pool,
    /// membership, grants, and health are all unchanged. Fail closed to
    /// read-only and record the reason on any mismatch.
    pub(super) fn maybe_resume_writers(
        &mut self,
        revision: Revision,
        layout: Box<Layout>,
        enabled: &BTreeMap<String, String>,
    ) -> Result<(Revision, Box<Layout>)> {
        self.maybe_resume_writers_with_editing(
            revision,
            layout,
            enabled,
            super::readiness::editing_available(),
        )
    }

    fn maybe_resume_writers_with_editing(
        &mut self,
        revision: Revision,
        layout: Box<Layout>,
        enabled: &BTreeMap<String, String>,
        editing_available: bool,
    ) -> Result<(Revision, Box<Layout>)> {
        let pool = revision.pool.clone();
        if !editing_available {
            return Ok((revision, layout));
        }
        let has_live_cohort = cohort::Cohort::lookup(&pool).is_some();
        if !has_live_cohort && layout.writers_active.is_some() {
            return Ok((revision, layout));
        }
        let Some(WriterResume::Clean {
            revision: clean_rev,
            area,
            folders,
            homes,
            grant_epoch,
        }) = self.writer_resume(&pool)?
        else {
            return Ok((revision, layout));
        };
        if self.loss_epoch(&pool)?.is_some() || activation::degraded(&layout) {
            record_renewal(&self.journal, &pool, RenewalReason::MemberLoss, true)?;
            return Ok((revision, layout));
        }
        if *clean_rev != revision {
            record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
            return Ok((revision, layout));
        }
        if self.grant_epoch()? != grant_epoch {
            record_renewal(&self.journal, &pool, RenewalReason::AccessChanged, false)?;
            return Ok((revision, layout));
        }
        let homes_map = clean_homes(&area, &folders, &homes);
        if homes_map.is_empty() {
            record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
            return Ok((revision, layout));
        }
        let mut plan: Vec<(String, Vec<String>)> = Vec::with_capacity(homes_map.len());
        for (home_area, fids) in &homes_map {
            let already_ready = cohort::Cohort::lookup_home(&pool, home_area)
                .is_some_and(|c| fids.iter().all(|fid| c.permits_folder(fid)));
            if already_ready {
                continue;
            }
            if !home_eligible(self, &pool, &layout, home_area) || fids.is_empty() {
                record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
                return Ok((revision, layout));
            }
            let mut live_folders = Vec::with_capacity(fids.len());
            for fid in fids {
                let Some(f) = layout
                    .folders
                    .iter()
                    .find(|f| f.id == *fid && f.retained_until.is_none() && f.area == *home_area)
                else {
                    record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
                    return Ok((revision, layout));
                };
                let edit_grants: Vec<_> =
                    f.grants.iter().filter(|g| g.edit == Some(true)).collect();
                if edit_grants.is_empty() {
                    record_renewal(&self.journal, &pool, RenewalReason::AccessChanged, false)?;
                    return Ok((revision, layout));
                }
                for g in edit_grants {
                    let current = enabled
                        .get(&g.account_uid)
                        .map(|name| (g.account_uid.as_str(), name.as_str()));
                    if !self.permits(&f.id, g, current)? {
                        record_renewal(&self.journal, &pool, RenewalReason::AccessChanged, false)?;
                        return Ok((revision, layout));
                    }
                }
                live_folders.push(f.id.clone());
            }
            plan.push((home_area.clone(), live_folders));
        }
        if plan.is_empty() {
            self.consume_clean_resume_homes(&pool, &revision, homes_map.keys())?;
            return Ok((revision, layout));
        }
        let target = budget::Load::default().target()?;
        let mut cur_rev = revision;
        let mut cur_layout = layout;
        let mut newly_opened_cohorts: Vec<std::sync::Arc<cohort::Cohort>> =
            Vec::with_capacity(plan.len());
        let mut validated: Vec<(std::sync::Arc<cohort::Cohort>, Vec<String>, Box<Layout>)> =
            Vec::with_capacity(plan.len());
        // Phase A: open and validate every cohort before preparing any folder,
        // so a failure partway through never leaves existing cohorts half-prepared.
        for (home_area, live_folders) in &plan {
            let (cohort, newly_opened) =
                if let Some(existing) = cohort::Cohort::lookup_home(&pool, home_area) {
                    (existing, false)
                } else {
                    let budget::Preparation::Ready(head) = self.prepare_writers(
                        &cur_rev,
                        home_area,
                        budget::Charge {
                            data: 0,
                            metadata: 4 << 20,
                            allocate: false,
                        },
                        target,
                        &Default::default(),
                    )?
                    else {
                        for c in newly_opened_cohorts {
                            let _ = c.retire(self);
                        }
                        record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
                        let super::Assembly::Ready { revision, layout } = self.reconcile(&pool)?
                        else {
                            return Ok((cur_rev, cur_layout));
                        };
                        return Ok((revision, layout));
                    };
                    match self.begin_writers(&head, home_area) {
                        Ok(c) => (c, true),
                        Err(e) => {
                            tracing::warn!(%pool, area = %home_area, %e, "automatic writer resume failed to open epoch");
                            for c in newly_opened_cohorts {
                                let _ = c.retire(self);
                            }
                            record_renewal(
                                &self.journal,
                                &pool,
                                RenewalReason::UncleanRestart,
                                true,
                            )?;
                            let super::Assembly::Ready { revision, layout } =
                                self.reconcile(&pool)?
                            else {
                                return Ok((cur_rev, cur_layout));
                            };
                            return Ok((revision, layout));
                        }
                    }
                };
            let current_layout = match cohort.validate(self) {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(%pool, area = %home_area, %e, "automatic writer resume failed validation");
                    if newly_opened {
                        let _ = cohort.retire(self);
                    }
                    for c in newly_opened_cohorts {
                        let _ = c.retire(self);
                    }
                    record_renewal(&self.journal, &pool, RenewalReason::UncleanRestart, true)?;
                    let super::Assembly::Ready { revision, layout } = self.reconcile(&pool)? else {
                        return Err(e);
                    };
                    return Ok((revision, layout));
                }
            };
            if live_folders
                .iter()
                .any(|fid| !current_layout.folders.iter().any(|f| f.id == *fid))
            {
                if newly_opened {
                    let _ = cohort.retire(self);
                }
                for c in newly_opened_cohorts {
                    let _ = c.retire(self);
                }
                record_renewal(&self.journal, &pool, RenewalReason::PoolChanged, false)?;
                let super::Assembly::Ready { revision, layout } = self.reconcile(&pool)? else {
                    return Err(invalid("folder missing during writer resume"));
                };
                return Ok((revision, layout));
            }
            cur_rev = cohort.head()?;
            cur_layout = current_layout.clone();
            if newly_opened {
                newly_opened_cohorts.push(cohort.clone());
            }
            validated.push((cohort, live_folders.clone(), current_layout));
        }
        // Phase B: prepare SMB folders on all validated cohorts. Track every
        // prepared (cohort, fid) pair so any failure unverifies folders already
        // added to existing (non-retired) workload cohorts before retiring
        // newly opened cohorts.
        let total_folders = match prepare_resume_folders(
            self,
            &pool,
            &validated,
            &newly_opened_cohorts,
            |store, cohort, f| cohort.prepare_folder(store, f),
        ) {
            Ok(n) => n,
            Err(e) => {
                let super::Assembly::Ready { revision, layout } = self.reconcile(&pool)? else {
                    return Err(e);
                };
                return Ok((revision, layout));
            }
        };
        // Phase C: remove resumed homes from Clean only after their SMB folders are prepared.
        self.consume_clean_resume_homes(&pool, &cur_rev, homes_map.keys())?;
        tracing::info!(%pool, homes = plan.len(), folders = total_folders, "resumed Smart SMB editing after clean restart");
        Ok((cur_rev, cur_layout))
    }

    fn consume_clean_resume_homes<'a>(
        &self,
        pool: &str,
        cur_rev: &Revision,
        resumed: impl IntoIterator<Item = &'a String>,
    ) -> Result<()> {
        let next = consume_clean_homes(self.writer_resume(pool)?, cur_rev, resumed);
        if let Some(keep) = next {
            self.record_writer_resume(pool, &keep)?;
        } else {
            record_renewal(&self.journal, pool, RenewalReason::UncleanRestart, false)?;
        }
        Ok(())
    }
}

pub(super) type CarriedClean = (BTreeMap<String, BTreeSet<String>>, u64);

fn prepare_resume_folders(
    store: &mut Store,
    pool: &str,
    validated: &[(std::sync::Arc<cohort::Cohort>, Vec<String>, Box<Layout>)],
    newly_opened_cohorts: &[std::sync::Arc<cohort::Cohort>],
    mut prepare_one: impl FnMut(&Store, &cohort::Cohort, &super::Folder) -> Result<()>,
) -> Result<usize> {
    let mut prepared: Vec<(std::sync::Arc<cohort::Cohort>, String)> = Vec::new();
    let mut total_folders = 0usize;
    for (cohort, live_folders, current_layout) in validated {
        for fid in live_folders {
            let f = current_layout
                .folders
                .iter()
                .find(|f| f.id == *fid)
                .ok_or_else(|| invalid("folder missing during writer resume"))?;
            if let Err(e) = prepare_one(store, cohort, f) {
                tracing::warn!(%pool, folder = %fid, %e, "automatic writer resume refused folder permissions");
                for (c, pfid) in &prepared {
                    c.unprepare_folder(pfid);
                }
                for c in newly_opened_cohorts {
                    let _ = c.retire(store);
                }
                record_renewal(&store.journal, pool, RenewalReason::AccessChanged, false)?;
                return Err(e);
            }
            prepared.push((cohort.clone(), fid.clone()));
        }
        total_folders += live_folders.len();
    }
    Ok(total_folders)
}

fn carry_clean_resume_for_epoch_open(
    current: Option<WriterResume>,
    base: &Revision,
) -> Option<(BTreeMap<String, BTreeSet<String>>, u64)> {
    let Some(WriterResume::Clean {
        revision: clean_rev,
        area,
        folders,
        homes,
        grant_epoch,
    }) = current
    else {
        return None;
    };
    if *clean_rev != *base {
        return None;
    }
    let map = clean_homes(&area, &folders, &homes);
    if map.is_empty() {
        return None;
    }
    Some((map, grant_epoch))
}

fn consume_clean_homes<'a>(
    current: Option<WriterResume>,
    cur_rev: &Revision,
    resumed: impl IntoIterator<Item = &'a String>,
) -> Option<WriterResume> {
    let Some(WriterResume::Clean {
        area,
        folders,
        homes,
        grant_epoch,
        ..
    }) = current
    else {
        return None;
    };
    let mut map = clean_homes(&area, &folders, &homes);
    for home in resumed {
        map.remove(home);
    }
    if map.is_empty() {
        None
    } else {
        Some(WriterResume::Clean {
            revision: Box::new(cur_rev.clone()),
            area: String::new(),
            folders: BTreeSet::new(),
            homes: map,
            grant_epoch,
        })
    }
}

#[test]
fn renewal_reason_priority_preserves_quarantine_and_loss() {
    assert!(RenewalReason::Quarantine.rank() > RenewalReason::MemberLoss.rank());
    assert!(RenewalReason::MemberLoss.rank() > RenewalReason::UncleanRestart.rank());
    assert!(RenewalReason::UncleanRestart.rank() > RenewalReason::AccessChanged.rank());
    assert!(RenewalReason::AccessChanged.rank() > RenewalReason::PoolChanged.rank());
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
    let store = Store::open_wait(mount.clone(), std::time::Duration::from_secs(3))?;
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

#[test]
fn writer_resume_clean_supports_multiple_homes_and_legacy_single_area() {
    let rev = Revision {
        pool: "pool-a".into(),
        installation: "inst-1".into(),
        generation: 7,
        writer_epoch: 0,
        grant_epoch: 3,
        txid: "tx-7".into(),
        parent: None,
        digest: "a".repeat(64),
        min_reader: 1,
        min_writer: 1,
    };
    let legacy = serde_json::json!({
        "state": "clean",
        "revision": rev,
        "area": "area-1",
        "folders": ["f1", "f2"],
        "grant_epoch": 3
    });
    let parsed: WriterResume = serde_json::from_value(legacy).unwrap();
    let WriterResume::Clean {
        area,
        folders,
        homes,
        ..
    } = parsed
    else {
        panic!("expected clean resume");
    };
    let map = clean_homes(&area, &folders, &homes);
    assert_eq!(map.len(), 1);
    assert!(map["area-1"].contains("f1"));
    assert!(map["area-1"].contains("f2"));

    let mut multi = BTreeMap::new();
    multi.insert("area-4disk".into(), BTreeSet::from(["safe4".into()]));
    multi.insert("area-3disk".into(), BTreeSet::from(["safe3".into()]));
    multi.insert("area-2disk".into(), BTreeSet::from(["safe2".into()]));
    multi.insert("fm-home".into(), BTreeSet::from(["fastapps".into()]));
    let resume = WriterResume::Clean {
        revision: Box::new(rev),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: multi.clone(),
        grant_epoch: 5,
    };
    let roundtrip: WriterResume =
        serde_json::from_str(&serde_json::to_string(&resume).unwrap()).unwrap();
    let WriterResume::Clean {
        area,
        folders,
        homes,
        ..
    } = roundtrip
    else {
        panic!("expected clean resume");
    };
    assert_eq!(clean_homes(&area, &folders, &homes), multi);
}

#[test]
fn clean_resume_carry_rejects_stale_revision_and_advances_on_match() {
    let rev = |generation: u64, digest_char: &str| Revision {
        pool: "pool-carry".into(),
        installation: "inst-1".into(),
        generation,
        writer_epoch: generation,
        grant_epoch: 3,
        txid: format!("tx-{generation}"),
        parent: None,
        digest: digest_char.repeat(64),
        min_reader: 1,
        min_writer: 1,
    };
    let rev_g = rev(10, "a");
    let rev_g1 = rev(11, "b");
    let rev_g3 = rev(13, "c");

    let mut homes = BTreeMap::new();
    homes.insert("home-a".into(), BTreeSet::from(["folder-a".into()]));
    homes.insert("home-b".into(), BTreeSet::from(["folder-b".into()]));
    let clean_at_g = WriterResume::Clean {
        revision: Box::new(rev_g.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: homes.clone(),
        grant_epoch: 3,
    };

    // Stale clean_rev (G != G+3, e.g. after disk pull/adjudicate/repair or pool change) MUST be rejected.
    assert!(carry_clean_resume_for_epoch_open(Some(clean_at_g.clone()), &rev_g3).is_none());

    // Exact match (clean_rev == base) carries ALL homes (including home-a itself) and advances to G+1.
    let carried = carry_clean_resume_for_epoch_open(Some(clean_at_g), &rev_g)
        .expect("matching base revision should carry Clean forward");
    assert_eq!(carried, (homes.clone(), 3));
    let advanced = WriterResume::Clean {
        revision: Box::new(rev_g1.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: carried.0,
        grant_epoch: carried.1,
    };
    assert!(carry_clean_resume_for_epoch_open(Some(advanced.clone()), &rev_g).is_none());
    assert!(carry_clean_resume_for_epoch_open(Some(advanced), &rev_g1).is_some());
}

#[test]
fn maybe_resume_writers_fails_closed_on_revision_mismatch_even_with_live_cohort() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    let pool = store.new_pool().unwrap();
    let rev_g = Revision {
        pool: pool.clone(),
        installation: store.installation().to_owned(),
        generation: 10,
        writer_epoch: 10,
        grant_epoch: 3,
        txid: "tx-10".into(),
        parent: None,
        digest: "a".repeat(64),
        min_reader: 1,
        min_writer: 1,
    };
    let rev_g3 = Revision {
        generation: 13,
        writer_epoch: 13,
        txid: "tx-13".into(),
        digest: "b".repeat(64),
        ..rev_g.clone()
    };
    let mut homes = BTreeMap::new();
    homes.insert("home-b".into(), BTreeSet::from(["folder-b".into()]));
    store
        .record_writer_resume(
            &pool,
            &WriterResume::Clean {
                revision: Box::new(rev_g),
                area: String::new(),
                folders: BTreeSet::new(),
                homes,
                grant_epoch: 3,
            },
        )
        .unwrap();

    // Register a live sibling cohort on home-a at G+3 (same grant_epoch = 3).
    cohort::register_test_live(rev_g3.clone(), "home-a", "ep-live");
    let layout = Layout {
        name: "smart".into(),
        members: vec![],
        areas: vec![],
        folders: vec![],
        writers_active: Some(("home-a".into(), "ep-live".into())),
        active_writer_homes: BTreeMap::from([("home-a".into(), "ep-live".into())]),
        retired: vec![],
        parity_sets: vec![],
        fast_mirrors: vec![],
        cache_attachments: vec![],
    };
    let enabled = BTreeMap::new();
    let (out_rev, _) = store
        .maybe_resume_writers_with_editing(rev_g3.clone(), Box::new(layout), &enabled, true)
        .unwrap();
    cohort::fence(&pool);

    assert_eq!(out_rev, rev_g3);
    assert!(matches!(
        store.writer_resume(&pool).unwrap(),
        Some(WriterResume::RenewalRequired {
            reason: RenewalReason::PoolChanged,
            ..
        })
    ));
}

#[test]
fn clean_resume_tracks_separate_homes_and_shared_workload_smb_home() {
    let rev = |generation: u64, ch: &str| Revision {
        pool: "pool-homes".into(),
        installation: "inst-1".into(),
        generation,
        writer_epoch: generation,
        grant_epoch: 4,
        txid: format!("tx-{generation}"),
        parent: None,
        digest: ch.repeat(64),
        min_reader: 1,
        min_writer: 1,
    };
    let g0 = rev(20, "a");
    let g1 = rev(21, "b");
    let g2 = rev(22, "c");

    // Case 1: separate homes — home-a (workload) opens at g0->g1, home-b (SMB) remains Clean at g1.
    let clean_sep = WriterResume::Clean {
        revision: Box::new(g0.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: BTreeMap::from([("home-b".into(), BTreeSet::from(["smb-b".into()]))]),
        grant_epoch: 4,
    };
    let (carried_sep, ge) = carry_clean_resume_for_epoch_open(Some(clean_sep), &g0).unwrap();
    let after_workload_open = WriterResume::Clean {
        revision: Box::new(g1.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: carried_sep,
        grant_epoch: ge,
    };
    // Opening home-b at g1->g2 carries home-b until prepare_folder finishes, then consume clears it.
    let (carried_smb, ge) =
        carry_clean_resume_for_epoch_open(Some(after_workload_open), &g1).unwrap();
    assert!(carried_smb.contains_key("home-b"));
    let after_smb_open = WriterResume::Clean {
        revision: Box::new(g2.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: carried_smb,
        grant_epoch: ge,
    };
    let resumed_sep = ["home-b".to_owned()];
    assert!(consume_clean_homes(Some(after_smb_open), &g2, &resumed_sep).is_none());

    // Case 2: shared home — home-shared hosts BOTH a workload and a writable SMB folder.
    // Opening home-shared for the workload at g0->g1 MUST keep home-shared in Clean at g1
    // until maybe_resume_writers prepares its SMB folder and consumes it.
    let clean_shared = WriterResume::Clean {
        revision: Box::new(g0.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: BTreeMap::from([("home-shared".into(), BTreeSet::from(["smb-shared".into()]))]),
        grant_epoch: 4,
    };
    let (carried_shared, ge) = carry_clean_resume_for_epoch_open(Some(clean_shared), &g0).unwrap();
    assert!(
        carried_shared.contains_key("home-shared"),
        "shared workload+SMB home must remain in Clean until maybe_resume_writers prepares its SMB folders"
    );
    let after_shared_workload_open = WriterResume::Clean {
        revision: Box::new(g1.clone()),
        area: String::new(),
        folders: BTreeSet::new(),
        homes: carried_shared,
        grant_epoch: ge,
    };
    // After maybe_resume_writers prepares smb-shared on the existing cohort, consuming clears Clean.
    let resumed_shared = ["home-shared".to_owned()];
    assert!(consume_clean_homes(Some(after_shared_workload_open), &g1, &resumed_shared).is_none());
}

#[test]
fn phase_b_rollback_unverifies_folders_on_existing_workload_cohort() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    let pool = store.new_pool().unwrap();
    let area = "10000000-0000-0000-0000-000000000001";
    let rev = Revision {
        pool: pool.clone(),
        installation: store.installation().to_owned(),
        generation: 12,
        writer_epoch: 12,
        grant_epoch: 3,
        txid: "tx-12".into(),
        parent: None,
        digest: "d".repeat(64),
        min_reader: 1,
        min_writer: 1,
    };
    let existing = cohort::register_test_live(rev, area, "0123456789abcdef0123456789abcdef");
    let mk_folder = |id: &str, name: &str| super::Folder {
        id: id.into(),
        name: name.into(),
        area: area.into(),
        subvolume_id: 256,
        subvolume_uuid: "20000000-0000-0000-0000-000000000001".into(),
        grants: vec![],
        retained_until: None,
        retained_from: None,
        snapshots: vec![],
        previous_versions: None,
    };
    let layout = Box::new(Layout {
        name: "smart".into(),
        members: vec![],
        areas: vec![],
        folders: vec![mk_folder("f1", "first"), mk_folder("f2", "second")],
        writers_active: Some((area.into(), "0123456789abcdef0123456789abcdef".into())),
        active_writer_homes: BTreeMap::from([(
            area.into(),
            "0123456789abcdef0123456789abcdef".into(),
        )]),
        retired: vec![],
        parity_sets: vec![],
        fast_mirrors: vec![],
        cache_attachments: vec![],
    });
    let validated = vec![(existing.clone(), vec!["f1".into(), "f2".into()], layout)];
    let res = prepare_resume_folders(
        &mut store,
        &pool,
        &validated,
        &[],
        |_store, cohort, f| {
            if f.id == "f1" {
                cohort::test_verify_folder(cohort, &f.id);
                assert!(cohort.permits_folder("f1"));
                Ok(())
            } else {
                Err(invalid("acl mismatch"))
            }
        },
    );
    assert!(res.is_err());
    // Existing workload cohort was NOT retired, so Phase B rollback MUST have
    // unverified f1 to prevent refresh_shares from publishing it read-write.
    assert!(!existing.permits_folder("f1"));
    assert!(matches!(
        store.writer_resume(&pool).unwrap(),
        Some(WriterResume::RenewalRequired {
            reason: RenewalReason::AccessChanged,
            ..
        })
    ));
    cohort::fence(&pool);
}

#[test]
fn begin_writers_failure_leaves_renewal_required_and_does_not_write_clean() {
    let (_dir, mut store, pool, mut layout, disks, _files) = super::tests::setup();
    let area = "10000000-0000-0000-0000-0000000000aa".to_owned();
    let plan_a = "a".repeat(64);
    let plan_b = "b".repeat(64);
    let rev_g = store
        .commit_layout(
            &pool,
            None,
            enzimos_server_protocol::SmartOperation::SmartPoolCreate,
            &plan_a,
            &layout,
            &disks,
        )
        .unwrap();
    let mut homes = BTreeMap::new();
    homes.insert("home-b".into(), BTreeSet::from(["folder-b".into()]));
    store
        .record_writer_resume(
            &pool,
            &WriterResume::Clean {
                revision: Box::new(rev_g.clone()),
                area: String::new(),
                folders: BTreeSet::new(),
                homes,
                grant_epoch: rev_g.grant_epoch,
            },
        )
        .unwrap();

    // Exercise real begin_writers_inner where open_writer_epoch records
    // RenewalRequired{UncleanRestart}, commits an active epoch at rev_g1, and
    // returns (rev_g1, Some(carried)), and then cohort.validate fails.
    let res = cohort::test_begin_writers_with_open(&mut store, &rev_g, &area, |s, base, a| {
        let carried = carry_clean_resume_for_epoch_open(s.writer_resume(&base.pool)?, base);
        assert!(carried.is_some());
        record_renewal(&s.journal, &base.pool, RenewalReason::UncleanRestart, false)?;
        layout.set_writer_home(a.to_owned(), "0123456789abcdef0123456789abcdef".into());
        let next_rev = s.commit_layout(
            &base.pool,
            Some(base),
            enzimos_server_protocol::SmartOperation::SmartPoolImport,
            &plan_b,
            &layout,
            &disks,
        )?;
        Ok((next_rev, carried))
    });
    assert!(res.is_err(), "cohort.validate should fail on unmounted fixture");
    assert!(
        matches!(
            store.writer_resume(&pool).unwrap(),
            Some(WriterResume::RenewalRequired {
                reason: RenewalReason::UncleanRestart,
                ..
            })
        ),
        "failed begin_writers must leave RenewalRequired on disk, never Clean{{next_rev}}"
    );
}
