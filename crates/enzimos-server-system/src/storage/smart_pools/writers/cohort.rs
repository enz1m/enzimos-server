//! Service-lifetime writer authority. Never reconstruct a live gate from an
//! existing open decision. Only the caller that opened it can hand out turns.
use super::super::{
    Layout, Result, Revision, Store, activation, invalid, linux::command, require, unavailable,
};
use super::admission::{Gate, Refused, Ticket};
use super::permits::Permits;
use super::recent::{self, Recent};
use super::request::Request;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};

/// The disks didn't confirm what was written.
const NOT_WRITTEN: &str = "smart-write-failed";

#[derive(Default)]
struct Registry {
    /// Active cohorts keyed by `(pool_id, area_fs_uuid)` so multiple qualified homes
    /// within the same Smart Pool can be edited concurrently without cross-blocking.
    active: BTreeMap<(String, String), Arc<Cohort>>,
    generation: BTreeMap<String, u64>,
    home_generation: BTreeMap<(String, String), u64>,
}
impl Registry {
    fn version(&self, pool: &str) -> u64 {
        self.generation.get(pool).copied().unwrap_or_default()
    }
    fn invalidate(&mut self, pool: &str) {
        let n = self.generation.entry(pool.to_owned()).or_default();
        *n = n.saturating_add(1);
        for ((p, _), c) in &self.active {
            if p == pool {
                c.gate.lock().unwrap_or_else(|e| e.into_inner()).fence();
            }
        }
    }
    #[cfg(test)]
    fn unchanged(&self, pool: &str, prior: u64) -> bool {
        prior != u64::MAX
            && self.version(pool) == prior
            && !self.active.keys().any(|(p, _)| p == pool)
    }
    fn home_version(&self, pool: &str, area: &str) -> (u64, u64) {
        (
            self.version(pool),
            self.home_generation
                .get(&(pool.into(), area.into()))
                .copied()
                .unwrap_or_default(),
        )
    }
    fn invalidate_home(&mut self, pool: &str, area: &str) {
        let key = (pool.to_owned(), area.to_owned());
        let n = self.home_generation.entry(key.clone()).or_default();
        *n = n.saturating_add(1);
        if let Some(c) = self.active.get(&key) {
            c.gate.lock().unwrap_or_else(|e| e.into_inner()).fence();
        }
    }
    fn unchanged_home(&self, pool: &str, area: &str, prior: (u64, u64)) -> bool {
        prior.0 != u64::MAX
            && prior.1 != u64::MAX
            && self.home_version(pool, area) == prior
            && !self
                .active
                .contains_key(&(pool.to_owned(), area.to_owned()))
    }
}
static POOLS: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

/// Verifies no unsettled pool/home intent job blocks SMB writer admission or completion.
pub(in super::super) fn check_no_blocking_intent_jobs(
    store: &Store,
    pool: &str,
    area: &str,
) -> Result<()> {
    require(
        !super::super::crypto::changing(&store.journal, pool)?
            && super::super::parity::reshape::pending_job(&store.journal, pool)?
                .is_none_or(|job| !job.closes(area)),
        "offline parity change in progress",
    )?;
    if super::super::parity::rebuild::pending(&store.journal, pool)?.is_some() {
        let l = store.layout_for_home(pool, Some(area))?;
        require(
            !super::super::parity::rebuild::blocks(&store.journal, pool, &l, area)?,
            "disk repair in progress",
        )?;
    }
    // The other homes don't change while a new one is made.
    require(
        super::super::create::pending(store, pool)?
            .is_none_or(|job| job.fs_uuid.as_deref() != Some(area)),
        "cannot admit writers while a parity create job is unsettled",
    )?;
    let pejob_path = format!("pools/{pool}/parity-expand-job");
    if store.journal.exists(&pejob_path)? {
        use super::super::parity::{ParityExpandJob, ParityExpandPhase};
        // Until the new room is attached, no home has changed.
        if let Some(job) = store
            .journal
            .single::<Option<ParityExpandJob>>(&pejob_path)?
            .filter(|job| {
                !matches!(
                    job.phase,
                    ParityExpandPhase::Provisioning | ParityExpandPhase::ArrayCreating
                )
            })
        {
            require(
                store
                    .verified_layout(pool)?
                    .parity_sets
                    .iter()
                    .any(|p| p.home_id == job.home_id && p.fs_uuid != area),
                "cannot admit writers while a parity expand job is unsettled",
            )?;
        }
    }
    let pevjob_path = format!("pools/{pool}/parity-evacuate-job");
    if store.journal.exists(&pevjob_path)? {
        let pevjob: Option<super::super::parity::ParityEvacuateJob> =
            store.journal.single(&pevjob_path)?;
        require(
            pevjob.is_none(),
            "cannot admit writers while a parity evacuate job is unsettled",
        )?;
    }
    require(
        super::super::disk_move::open_job(store, pool)?.is_none_or(|job| job.area_uuid != area),
        "the files of this folder are moving to other disks",
    )?;
    require(
        super::super::cache_replace::pending(store, pool)?.is_none(),
        "cache replacement pending",
    )?;
    let cajob_path = format!("pools/{pool}/cache-attach-job");
    if store.journal.exists(&cajob_path)? {
        let cajob: Option<super::super::ssd_tier::CacheAttachJob> =
            store.journal.single(&cajob_path)?;
        if let Some(job) = cajob {
            let preparing = super::super::pool_owners().lock().is_ok_and(|owners| {
                owners
                    .get(pool)
                    .is_some_and(|(owner, _)| owner == "smart-cache-attach")
            });
            require(
                preparing && !job.decided && job.pool == pool,
                "cache attachment pending",
            )?;
            let layout = store.layout_for_home(pool, Some(area))?;
            let (_, origin, _) =
                super::super::ssd_tier::resolve_cache_origin(pool, &job.home_id, &layout)?;
            require(origin != area, "this folder is getting an SSD cache")?;
        }
    }
    let cdjob_path = format!("pools/{pool}/cache-detach-job");
    if store.journal.exists(&cdjob_path)? {
        let cdjob: Option<super::super::ssd_tier::CacheDetachJob> =
            store.journal.single(&cdjob_path)?;
        require(
            cdjob.is_none(),
            "cannot admit writers while a cache detach job is unsettled",
        )?;
    }
    let fmrjob_path = format!("pools/{pool}/fast-mirror-replace-job");
    if store.journal.exists(&fmrjob_path)?
        && let Some(fmrjob) = store
            .journal
            .single::<Option<super::super::ssd_tier::FastMirrorReplaceJob>>(&fmrjob_path)?
    {
        require(
            fmrjob.phase != super::super::ssd_tier::FastMirrorReplacePhase::ReadyToCommit,
            "cannot admit writers while a FastMirror replacement is cutting over",
        )?;
    }
    Ok(())
}

/// Read-only loss generation lookup for home-scoped closure (does NOT fence sibling cohorts!).
pub(super) fn pool_loss_version(pool: &str) -> Result<u64> {
    let registry = POOLS
        .lock()
        .map_err(|_| unavailable("writer registry unavailable"))?;
    let generation = registry.version(pool);
    require(generation != u64::MAX, "loss generation exhausted")?;
    Ok(generation)
}

pub struct Cohort {
    pub revision: Revision,
    head: Mutex<Revision>,
    load: Mutex<super::budget::Load>,
    pub area: String,
    epoch: String,
    recent: Mutex<Option<Recent>>,
    gate: Mutex<Gate>,
    worker: Mutex<Option<Arc<super::channel::Worker>>>,
    /// A turn that got its permit and never said that it was over.
    abandoned: Mutex<Option<Ticket>>,
    pub(super) permits: Arc<Permits>,
}

pub(crate) fn fence(pool: &str) {
    POOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .invalidate(pool);
}

pub(crate) fn fence_home(pool: &str, area: &str) {
    POOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .invalidate_home(pool, area);
}

/// A disk of this home is gone. Every verification in progress for the pool
/// starts over, but only this home stops accepting writes.
pub(in super::super) fn note_loss(pool: &str, area: &str) {
    let mut registry = POOLS.lock().unwrap_or_else(|e| e.into_inner());
    let n = registry.generation.entry(pool.to_owned()).or_default();
    *n = n.saturating_add(1);
    registry.invalidate_home(pool, area);
}

/// Keep the in-memory loss observation effective across an offline check,
/// even if both paths return and the incident journal could not be written.
pub(super) fn offline_generation(pool: &str) -> Result<u64> {
    // This can wait for the disks, which must not hold up the other pools.
    for cohort in Cohort::lookup_all(pool) {
        require(cohort.close_admission()?, "unconfirmed writer completion")?;
    }
    let registry = POOLS
        .lock()
        .map_err(|_| unavailable("writer registry unavailable"))?;
    for ((p, _), cohort) in &registry.active {
        if p == pool {
            require(cohort.close_admission()?, "unconfirmed writer completion")?;
        }
    }
    let generation = registry.version(pool);
    require(generation != u64::MAX, "loss generation exhausted")?;
    Ok(generation)
}

impl Store {
    /// Store is already exclusive and no worker may run while opening.
    pub fn begin_writers(&mut self, base: &Revision, area: &str) -> Result<Arc<Cohort>> {
        self.begin_writers_with(base, area, |s| {
            s.open_writer_epoch(base, area).map(|r| (r, None))
        })
    }

    pub(in super::super) fn begin_writers_with(
        &mut self,
        base: &Revision,
        area: &str,
        open: impl FnOnce(&mut Store) -> Result<(Revision, Option<Box<Layout>>)>,
    ) -> Result<Arc<Cohort>> {
        require(
            !super::super::pool_held(&base.pool),
            super::super::POOL_BUSY,
        )?;
        // Consult the per-pool admission fence at writer admission.
        self.check_pool_admitted(&base.pool)?;
        // Enforce all durable intent fences at writer admission.
        check_no_blocking_intent_jobs(self, &base.pool, area)?;
        let before = {
            let pools = POOLS
                .lock()
                .map_err(|_| unavailable("writer registry unavailable"))?;
            require(
                !pools
                    .active
                    .contains_key(&(base.pool.clone(), area.to_owned())),
                "previous writer cohort remains for home",
            )?;
            pools.home_version(&base.pool, area)
        };
        let kept = self.kept_epochs(&base.pool)?;
        let (revision, verified) = open(self)?;
        let cohort = self.admit_writers(base, &revision, area, before, verified);
        // Nobody could save yet, so without a loss the home needs no check.
        if cohort.is_err()
            && revision == *base
            && POOLS
                .lock()
                .is_ok_and(|pools| pools.unchanged_home(&base.pool, area, before))
            && let Err(e) = self.restore_epochs(&base.pool, &kept)
        {
            tracing::warn!(pool = %base.pool, %area, %e, "failed opening not taken back");
        }
        cohort
    }

    fn admit_writers(
        &self,
        base: &Revision,
        revision: &Revision,
        area: &str,
        before: (u64, u64),
        verified: Option<Box<Layout>>,
    ) -> Result<Arc<Cohort>> {
        super::super::failpoint("admit-writers")?;
        // A combined grant already reopened every member under this lock.
        let layout = match verified {
            Some(layout) => layout,
            None => self.verified_layout(&base.pool)?,
        };
        super::super::jobs::verify_layout(revision, &layout)?;
        let epoch = layout
            .writer_epoch_for(area)
            .ok_or_else(|| invalid("missing writer epoch"))?
            .to_owned();
        let permits = Permits::new();
        let mut gate = Gate::default();
        gate.permits = Some(permits.clone());
        gate.open(&epoch)
            .map_err(|_| invalid("invalid writer epoch"))?;
        let cohort = Arc::new(Cohort {
            head: Mutex::new(revision.clone()),
            load: Mutex::default(),
            revision: revision.clone(),
            area: area.into(),
            epoch,
            recent: Mutex::default(),
            gate: Mutex::new(gate),
            worker: Mutex::default(),
            abandoned: Mutex::default(),
            permits,
        });
        // A loss observed while opening must also invalidate the pending
        // gate, even if its incident write fails and both paths return.
        cohort.validate(self)?;
        {
            let mut pools = POOLS
                .lock()
                .map_err(|_| unavailable("writer registry unavailable"))?;
            require(
                pools.unchanged_home(&base.pool, area, before),
                "writer opening interrupted by loss",
            )?;
            // Advance sibling cohorts' heads & live SMB bindings to the new pool revision before publishing this cohort.
            if pools.active.keys().any(|(p, _)| p == &base.pool) {
                super::super::readiness::advance_writers(base, revision, &layout)?;
            }
            for ((p, _), sibling) in &pools.active {
                if p == &base.pool
                    && let Ok(mut h) = sibling.head.lock()
                {
                    *h = revision.clone();
                }
            }
            pools
                .active
                .insert((base.pool.clone(), area.to_owned()), cohort.clone());
        }
        Ok(cohort)
    }
}

/// Only after fence(), which serializes with issuing A. No gate or
/// registry lock may be held while waiting for the worker to exit.
pub(crate) fn stop_worker(pool: &str) -> Result<()> {
    Cohort::lookup_all(pool)
        .iter()
        .try_for_each(|c| c.stop_worker())
}
impl Cohort {
    pub(in super::super) fn stop_worker(&self) -> Result<()> {
        let worker = self
            .worker
            .lock()
            .map_err(|_| unavailable("worker unavailable"))?
            .clone();
        if let Some(w) = worker {
            w.terminate()?;
            tracing::warn!(pool = %self.revision.pool, area = %self.area, "isolated outstanding Samba worker");
        }
        self.permits.stop()
    }
    /// Give up a closed home without verifying it. Its epoch stays open, so the
    /// disks are compared before anyone writes to it again.
    pub(in super::super) fn forget(&self) {
        POOLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .remove(&(self.revision.pool.clone(), self.area.clone()));
    }
    pub(in super::super) fn attach_workloads(
        &self,
        name: &str,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut gate = self.gate.lock().map_err(|_| invalid("gate unavailable"))?;
        require(gate.open_for_workloads(), "writer fenced")?;
        publish()?;
        gate.workload = Some(name.into());
        Ok(())
    }
    pub(in super::super) fn hosts_workloads(&self) -> bool {
        self.gate
            .lock()
            .map_or(true, |gate| gate.workload.is_some())
    }
    /// Keeps the home open while the server itself writes into it.
    pub(in super::super) fn begin_filling(&self, flag: super::super::audit::Flag) -> Result<()> {
        let mut gate = self.gate.lock().map_err(unavailable)?;
        require(
            gate.open_for_workloads() && gate.filling.is_none(),
            "writer fenced",
        )?;
        gate.filling = Some(flag);
        Ok(())
    }
    /// Call when nothing writes any more.
    pub(in super::super) fn filled(&self) {
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        gate.filling = None;
    }
    pub(in super::super) fn is_filling(&self) -> bool {
        self.gate.lock().is_ok_and(|gate| gate.filling.is_some())
    }
    pub(in super::super) fn stop_filling(&self) {
        if let Some(filling) = &self.gate.lock().unwrap_or_else(|e| e.into_inner()).filling {
            filling.stop();
        }
    }
    fn end_filling(&self) -> bool {
        let start = std::time::Instant::now();
        loop {
            let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let Some(filling) = &gate.filling else {
                return true;
            };
            filling.stop();
            drop(gate);
            if start.elapsed() > std::time::Duration::from_secs(20) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    pub(in super::super) fn has_editors(&self) -> bool {
        self.gate.lock().map_or(true, |gate| gate.has_editors())
    }
    pub fn lookup(pool: &str) -> Option<Arc<Self>> {
        let pools = POOLS.lock().ok()?;
        pools
            .active
            .iter()
            .find(|((p, _), _)| p == pool)
            .map(|(_, c)| c.clone())
    }
    pub(in super::super) fn no_edits(pool: &str, area: &str) -> bool {
        let Ok(pools) = POOLS.try_lock() else {
            return false;
        };
        let Some(home) = pools.active.get(&(pool.to_owned(), area.to_owned())) else {
            return true;
        };
        home.gate.try_lock().is_ok_and(|gate| gate.no_edits()) && home.permits.no_edits()
    }

    pub fn lookup_home(pool: &str, area: &str) -> Option<Arc<Self>> {
        POOLS
            .lock()
            .ok()?
            .active
            .get(&(pool.to_owned(), area.to_owned()))
            .cloned()
    }
    pub fn lookup_all(pool: &str) -> Vec<Arc<Self>> {
        let Ok(pools) = POOLS.lock() else {
            return Vec::new();
        };
        pools
            .active
            .iter()
            .filter(|((p, _), _)| p == pool)
            .map(|(_, c)| c.clone())
            .collect()
    }
    pub(in super::super) fn advance_pool_heads(pool: &str, next: &Revision) {
        if let Ok(pools) = POOLS.lock() {
            for ((p, _), c) in &pools.active {
                if p == pool
                    && let Ok(mut h) = c.head.lock()
                {
                    *h = next.clone();
                }
            }
        }
    }
    pub(in super::super) fn prepare_folder(
        &self,
        store: &Store,
        folder: &super::super::Folder,
    ) -> Result<()> {
        let layout = self.validate(store)?;
        require(
            folder.area == self.area && layout.folders.contains(folder),
            "writer folder changed",
        )?;
        super::super::audit::initial_acl(store, &self.revision.pool, &layout, folder)?;
        self.validate(store)?;
        self.gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?
            .verified(&self.epoch, &folder.id)
            .map_err(|_| invalid("writer setup interrupted"))
    }
    pub(in super::super) fn unprepare_folder(&self, folder: &str) {
        if let Ok(mut gate) = self.gate.lock() {
            gate.unverify(folder);
        }
    }
    /// No folder is editable and no application uses the home.
    pub(in super::super) fn idle(&self) -> bool {
        self.gate.lock().is_ok_and(|gate| gate.idle())
    }
    pub(in super::super) fn permits_folder(&self, folder: &str) -> bool {
        self.gate
            .lock()
            .is_ok_and(|gate| gate.permits_folder(folder))
    }
    pub fn enqueue(&self, r: &Request) -> std::result::Result<Ticket, Refused> {
        let id = u128::from_str_radix(&r.folder, 16).map_err(|_| Refused::Invalid)?;
        if stopping() {
            return Err(Refused::Closed);
        }
        self.gate
            .lock()
            .map_err(|_| Refused::Closed)?
            .enqueue(id, r.session, r.bytes)
    }
    pub fn dispatch(&self) -> Option<Ticket> {
        self.gate.lock().ok()?.dispatch()
    }
    pub fn head(&self) -> Result<Revision> {
        self.head
            .lock()
            .map(|h| h.clone())
            .map_err(|_| unavailable("writer head unavailable"))
    }
    fn recent(&self) -> std::sync::MutexGuard<'_, Option<Recent>> {
        self.recent.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn validate(&self, store: &Store) -> Result<Box<Layout>> {
        Ok(self.check(store)?.0)
    }
    /// Whether space assessed earlier still covers this charge.
    pub(in super::super) fn covers(&self, charge: super::budget::Charge) -> bool {
        self.recent()
            .as_ref()
            .is_some_and(|r| r.covers(&self.area, charge))
    }
    /// Call after `Recent::ahead` of a charge was found to fit.
    pub(in super::super) fn assessed(&self) -> Result<()> {
        self.recent()
            .as_mut()
            .map_or(Ok(()), |r| r.grant(&self.area))
    }
    pub(in super::super) fn covers_apps(&self) -> bool {
        self.recent()
            .as_ref()
            .is_some_and(|r| r.covers_apps(&self.area))
    }
    pub(in super::super) fn assessed_apps(&self) -> Result<()> {
        self.recent()
            .as_mut()
            .map_or(Ok(()), |r| r.grant_apps(&self.area))
    }
    /// Also tells whether every device was looked at again.
    fn check(&self, store: &Store) -> Result<(Box<Layout>, bool)> {
        let head = self.head()?;
        if let Some(layout) = self
            .recent()
            .as_ref()
            .and_then(|r| r.layout(&head, &self.area))
        {
            return Ok((layout, false));
        }
        Ok((self.fresh(store, head)?.0, true))
    }
    fn fresh(
        &self,
        store: &Store,
        head: Revision,
    ) -> Result<(Box<Layout>, Option<activation::VerifiedArea>)> {
        let changes = super::super::journal::changes();
        let pool = &self.revision.pool;
        let (mut layout, mut probe) = self.verify(store)?;
        let mirrors = recent::Mirrors::read(pool, &layout, &self.area)?;
        if !mirrors.complete() {
            // It may have lost that side after it was verified.
            (layout, probe) = self.verify(store)?;
        }
        let root = super::home_mount_path(pool, &layout, &self.area)?;
        let checked = Recent::new(changes, head, layout.clone(), (&self.area, root), mirrors)?;
        *self.recent() = Some(checked);
        let probe = probe.filter(|_| {
            !super::super::journal::writing()
                && changes == super::super::journal::changes()
                && !super::super::replacing(pool)
        });
        Ok((layout, probe))
    }
    fn verify(&self, store: &Store) -> Result<(Box<Layout>, Option<activation::VerifiedArea>)> {
        let pool = &self.revision.pool;
        check_no_blocking_intent_jobs(store, pool, &self.area)?;
        let l = store.layout_for_home(pool, Some(&self.area))?;
        super::super::jobs::verify_layout(&self.head()?, &l)?;
        store.check_home_loss(pool, &l, &self.area)?;
        require(
            l.writer_epoch_for(&self.area) == Some(self.epoch.as_str()),
            "stale writer capability",
        )?;
        match super::WriterHome::resolve(&l, &self.area) {
            Some(super::WriterHome::ParitySet { home_id, .. }) => {
                let ps = l
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == home_id)
                    .ok_or_else(|| invalid("parity writer home offline"))?;
                super::super::parity::validate_parity_for_smb(store, pool, &l, ps)?;
                return Ok((l, None));
            }
            Some(super::WriterHome::FastMirror { home_id, .. }) => {
                let fm = l
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == home_id)
                    .ok_or_else(|| invalid("FastMirror writer home offline"))?;
                super::super::ssd_tier::validate_fast_mirror_for_smb(pool, fm, &store.journal)?;
                return Ok((l, None));
            }
            Some(super::WriterHome::Area { .. }) => {}
            None => return Err(invalid("writer home offline")),
        }
        activation::home_writable(pool, &l, &self.area)?;
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == self.area)
            .ok_or_else(|| invalid("writer area offline"))?;
        let root = activation::path(pool, &self.area);
        if let Some(ca) = super::cache_attachment_for_home(&l, &self.area)
            && matches!(
                ca.ownership,
                super::super::ssd_tier::CacheOwnership::Attached { .. }
            )
        {
            require(super::eligible(&l, a), "ineligible cached writer area")?;
            let m = l
                .members
                .iter()
                .find(|m| a.legs.contains(&m.records_guid))
                .ok_or_else(|| invalid("missing cached area origin member"))?;
            let origin_lv = activation::lv_path(pool, m, &self.area);
            super::super::ssd_tier::validate_cache_for_smb(
                pool,
                ca,
                &origin_lv,
                &root,
                Some(&store.journal),
            )?;
            return Ok((l, None));
        }
        let v = store.probe(pool, &l, a)?;
        require(
            super::eligible(&l, a) && v.status.writable && v.bindings == a.devices,
            "writer device changed",
        )?;
        let allowed_refs: Vec<&str> = v.paths.iter().map(String::as_str).collect();
        require(
            super::super::readiness::verify_mount_backing_device_in_set(&root, &allowed_refs)?,
            "writer root backing device mismatch",
        )?;
        super::super::linux::no_device_errors(&root)?;
        Ok((l, Some(v)))
    }
    fn unchanged(
        &self,
        store: &Store,
        layout: &Layout,
        probe: Option<activation::VerifiedArea>,
    ) -> Result<()> {
        let pool = &self.revision.pool;
        match super::WriterHome::resolve(layout, &self.area) {
            Some(super::WriterHome::Area { .. }) => {
                if !super::home_has_attached_cache(layout, &self.area) {
                    let a = layout
                        .areas
                        .iter()
                        .find(|a| a.fs_uuid == self.area)
                        .ok_or_else(|| invalid("missing completion area"))?;
                    growth_check(pool, layout, a, probe)?;
                }
                store.check_home_loss(pool, layout, &self.area)
            }
            Some(super::WriterHome::ParitySet { .. }) => {
                store.check_home_loss(pool, layout, &self.area)
            }
            Some(super::WriterHome::FastMirror { .. }) => Ok(()),
            None => Err(invalid("missing completion writer home")),
        }
    }
    /// Every check there is, whatever was found a moment ago.
    pub(super) fn check_all(&self, store: &Store) -> Result<(Box<Layout>, recent::Mirrors)> {
        *self.recent() = None;
        let (layout, probe) = self.fresh(store, self.head()?)?;
        self.unchanged(store, &layout, probe)?;
        let mirrors = self.recent().as_ref().map(|r| r.mirrors.clone());
        Ok((layout, mirrors.unwrap_or_default()))
    }
    pub(super) fn watermark(&self, bytes: u64) -> Result<u64> {
        self.load
            .lock()
            .map_err(|_| unavailable("load accounting unavailable"))?
            .observe(std::time::Instant::now(), bytes)
    }
    /// Hold Store through durable verification and the nonblocking release
    /// of the VFS callback. Samba alone controls subsequent reply delivery.
    pub fn complete(
        &self,
        store: &Store,
        ticket: Ticket,
        edited: bool,
        release: impl FnOnce(),
    ) -> Result<()> {
        let pool = &self.revision.pool;
        let verified = (|| {
            let head = self.head()?;
            if edited {
                let known = self
                    .recent()
                    .as_ref()
                    .and_then(|r| r.layout(&head, &self.area));
                let layout =
                    known.map_or_else(|| store.layout_for_home(pool, Some(&self.area)), Ok)?;
                recent::sync(&super::home_mount_path(pool, &layout, &self.area)?)
                    .map_err(|e| crate::operation::Refusal(NOT_WRITTEN, e.1))?;
            }
            // Read the device errors after the sync that could have caused them.
            let (layout, looked) = self.check(store)?;
            if looked {
                self.unchanged(store, &layout, None)?;
                self.permits.clear_failing();
            }
            Ok(())
        })();
        // The edit is on the disks, but it stays unconfirmed.
        let waits = verified.as_ref().is_err_and(|e| {
            super::super::parity::pending(e) || e.0 != NOT_WRITTEN && self.repeat(e)
        });
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        if let Err(e) = verified {
            if !waits {
                gate.fence();
            }
            let _ = gate.finish(ticket, &self.epoch, || {});
            return Err(e);
        }
        gate.finish(ticket, &self.epoch, release)
            .map_err(|_| invalid("writer completion fenced"))
    }
    /// Atomically fences admission only when no write is in flight; returns `Ok(false)` without leaving the gate fenced.
    pub(in super::super) fn close_for_maintenance(
        &self,
        _lease: &super::priority::Lease<'_>,
    ) -> Result<bool> {
        self.close(Gate::close_for_maintenance)
    }
    /// Refuses, and lets the edits go on, unless they finish soon.
    fn close(&self, close: impl FnOnce(&mut Gate) -> bool) -> Result<bool> {
        const SOON: std::time::Duration = std::time::Duration::from_secs(3);
        self.end_abandoned();
        if !self.end_filling() {
            return Ok(false);
        }
        // Most of it before the pause, which clients notice.
        let sync = || self.permits.sync(&self.revision.pool, &self.area);
        let mut synced = sync();
        if synced.is_ok() {
            let still = self.permits.pause(SOON);
            if still {
                synced = sync();
            }
            let closed = still && synced.is_ok() && {
                self.permits.set_clean();
                close(&mut self.gate.lock().unwrap_or_else(|e| e.into_inner()))
            };
            self.permits.resume();
            if synced.is_ok() {
                return Ok(closed);
            }
        }
        // Not closed, and no error yet either.
        if synced.as_ref().is_err_and(super::super::parity::pending) {
            return synced.map(|()| false);
        }
        // Only the open root of the home knows about this error, and nobody
        // may be left to hear about it. The caller can hold the registry.
        self.gate.lock().unwrap_or_else(|e| e.into_inner()).fence();
        self.look_into(Some(true));
        synced.map(|()| false)
    }
    pub(in super::super) fn recorded_in(&self, layout: &Layout) -> bool {
        layout.writer_epoch_for(&self.area) == Some(self.epoch.as_str())
    }
    pub(in super::super) fn admitting(&self) -> bool {
        self.gate.lock().is_ok_and(|gate| gate.open_for_workloads())
    }
    pub fn close_admission(&self) -> Result<bool> {
        self.close(|gate| {
            if !gate.drained() && gate.open_for_workloads() {
                return false;
            }
            gate.fence();
            gate.drained()
        })
    }
    /// Verifies only this home's replicas before clearing its durable epoch, leaving sibling cohorts intact.
    pub fn retire_home(self: &Arc<Self>, store: &mut Store) -> Result<()> {
        self.retire_scope(store, false)
    }

    pub(in super::super) fn retire_scope(
        self: &Arc<Self>,
        store: &mut Store,
        only_home: bool,
    ) -> Result<()> {
        require(self.close_admission()?, "writer still executing")?;
        let pool = &self.revision.pool;
        require(
            Self::lookup_home(pool, &self.area).is_some_and(|c| Arc::ptr_eq(&c, self)),
            "writer cohort changed",
        )?;
        if store.verified_layout(pool)?.home_closed(&self.area) {
            self.forget();
            return Ok(());
        }
        let has_siblings = Self::lookup_all(pool).len() > 1;
        if only_home || has_siblings {
            let head = self.head()?;
            let observed = pool_loss_version(pool)?;
            let next = store.close_writer_home_epoch(&head, &self.area, observed)?;
            let next_layout = store.verified_layout(pool)?;
            POOLS
                .lock()
                .map_err(|_| unavailable("writer registry unavailable"))?
                .active
                .remove(&(pool.clone(), self.area.clone()));
            super::super::readiness::advance_writers(&head, &next, &next_layout)?;
            Self::advance_pool_heads(pool, &next);
            return Ok(());
        }
        store.activate_at_start(pool)?;
        let l = store.verified_layout(pool)?;
        require(
            l.unverified_homes().is_empty(),
            "writer verification incomplete",
        )?;
        POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?
            .active
            .remove(&(pool.clone(), self.area.clone()));
        Ok(())
    }

    pub fn retire(self: &Arc<Self>, store: &mut Store) -> Result<()> {
        self.retire_home(store)
    }

    /// Drains all active home cohorts in `pool` and verifies every durable writer home before clearing any epoch.
    pub fn retire_all(pool: &str, store: &mut Store) -> Result<()> {
        let active = Self::lookup_all(pool);
        for c in &active {
            require(c.close_admission()?, "writer still executing")?;
        }
        store.activate_at_start(pool)?;
        let l = store.verified_layout(pool)?;
        require(
            l.unverified_homes().is_empty(),
            "writer verification incomplete",
        )?;
        let mut pools = POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?;
        pools.active.retain(|(p, _), _| p != pool);
        Ok(())
    }
}

static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static STOP_BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub(crate) fn failed_by_stop(at: std::time::Instant) -> bool {
    STOP_BEGAN
        .get()
        .is_some_and(|stop| at + std::time::Duration::from_secs(2) >= *stop)
}

/// Background work must not open homes again while they are being closed.
pub(crate) fn stopping() -> bool {
    STOPPING.load(std::sync::atomic::Ordering::Acquire)
}

/// Called as soon as the service is asked to stop.
pub fn begin_stop() {
    STOP_BEGAN.get_or_init(std::time::Instant::now);
    STOPPING.store(true, std::sync::atomic::Ordering::Release);
    crate::storage::shares::interrupt_samba_wait();
}

/// Whether work failed only because the service stops. The programs it runs
/// are told to end at the same moment, and can be gone before the service has
/// noticed.
pub(crate) fn ended_by_stop() -> bool {
    (0..20).any(|_| {
        stopping() || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            false
        }
    })
}

pub fn shutdown(mount: IntentMount) {
    begin_stop();
    let cohorts: Vec<_> = POOLS
        .lock()
        .map(|pools| pools.active.values().cloned().collect())
        .unwrap_or_default();
    // Outlasts a write that waits its full turn.
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut open = cohorts.clone();
    loop {
        open.retain(|c| !c.close_admission().unwrap_or(false));
        if open.is_empty() || std::time::Instant::now() > limit {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for c in &open {
        tracing::warn!(pool = %c.revision.pool, area = %c.area, "writes still running at shutdown");
    }
    for c in &cohorts {
        let pool = &c.revision.pool;
        if let Err(e) = super::super::readiness::stop_area_folders(pool, &c.area) {
            tracing::warn!(%pool, area = %c.area, %e, "shares not closed at shutdown");
        }
    }
    // The next start can't see any more that a file system stopped.
    let pools: std::collections::BTreeSet<_> = cohorts.iter().map(|c| &c.revision.pool).collect();
    for pool in pools {
        if !super::super::damage::any_stopped(pool).unwrap_or(true) {
            continue;
        }
        let Some(known) = super::super::store::get_cached_layout_snapshot(pool) else {
            continue;
        };
        if let Err(e) = super::super::journal::Journal::for_dispatch(mount.clone())
            .and_then(|j| super::super::damage::record(&j, pool, &known.layout))
        {
            tracing::warn!(%pool, %e, "file system errors not recorded at shutdown");
        }
    }
    let pools = cohorts.iter().map(|c| c.revision.pool.clone()).collect();
    let start = std::time::Instant::now();
    loop {
        let last = start.elapsed() > std::time::Duration::from_secs(45);
        match super::super::parity::session::shutdown(mount.clone(), &pools, last) {
            Err(e) if last => {
                tracing::warn!(%e, "parity homes not closed, they need a check at the next start");
            }
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            Ok(()) => {}
        }
        break;
    }
}

fn growth_check(
    pool: &str,
    l: &Layout,
    a: &super::Area,
    probe: Option<activation::VerifiedArea>,
) -> Result<()> {
    let live = if l.home_degraded(&a.fs_uuid) {
        activation::probe(pool, l, a)?
    } else if let Some(v) = probe.filter(|_| {
        a.legs.len() == 2 && !a.striped() && a.preset == enzimos_server_protocol::SmartPreset::Safe
    }) {
        // Only a fresh probe under this Store lock can supply the bindings.
        super::growth::measured(pool, l, a, false, Some(v))?.1
    } else {
        super::growth::measure(pool, l, a)?.1
    };
    require(live.bindings == a.devices, "completion geometry changed")
}

#[test]
fn home_fence_interrupts_pending_admission_without_invalidating_siblings() {
    let mut registry = Registry::default();
    let first = registry.home_version("pool", "first");
    let sibling = registry.home_version("pool", "sibling");
    registry.invalidate_home("pool", "first");
    assert!(!registry.unchanged_home("pool", "first", first));
    assert!(registry.unchanged_home("pool", "sibling", sibling));
}

#[test]
fn an_incident_while_opening_invalidates_only_that_pool() {
    let mut registry = Registry::default();
    let before = registry.version("first");
    registry.invalidate("first");
    assert!(!registry.unchanged("first", before));
    assert!(registry.unchanged("second", before));
}

impl Cohort {
    /// Acquire a fresh binding both before dispatch and after the sync.
    /// Loss invalidation is independent of Store and may race either probe.
    pub fn authorize(&self, store: &Store, r: &Request) -> Result<(String, u64)> {
        require(
            self.permits_folder(&r.folder),
            "folder permissions unverified",
        )?;
        let layout = self.validate(store)?;
        let head = self.head()?;
        let mut recent = self.recent();
        let known = recent
            .as_mut()
            .map(|r| &mut r.known)
            .ok_or_else(|| invalid("writer home not verified"))?;
        super::super::readiness::writer_binding(store, &head, &layout, r, known)
    }
}

impl Cohort {
    /// The caller holds Store, so no SMB write is in flight.
    pub(in super::super) fn extend(
        &self,
        store: &mut Store,
        layout: &Layout,
        delta: u64,
        held: &BTreeMap<String, u64>,
    ) -> Result<Box<Layout>> {
        // Edits with a permit do not wait for Store.
        let _quiet = super::permits::quiet(std::time::Duration::from_secs(10))?;
        // Nothing may stop halfway once the larger home is on record.
        store.journal.prompt = false;
        let pool = &self.revision.pool;
        let current = self.head()?;
        let head = store.extend_home(&current, &self.area, delta, held, layout)?;
        require(
            head.generation == current.generation + 1
                && head.parent.as_ref() == Some(&current.digest),
            "growth decision changed",
        )?;
        let next = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&head, &next)?;
        require(
            next.writers_active == layout.writers_active
                && next.active_writer_homes == layout.active_writer_homes
                && next.folders == layout.folders,
            "growth changed writer scope",
        )?;
        readiness::advance_writers(&current, &head, &next)?;
        Self::advance_pool_heads(pool, &head);
        Ok(next)
    }

    /// Serve an already scheduled request under Store. One that has to wait
    /// for a sleeping disk comes back, to be scheduled again.
    pub fn serve(
        &self,
        store: &mut Store,
        ticket: Ticket,
        channel: super::channel::Channel,
    ) -> Result<Option<super::channel::Channel>> {
        use super::{Capacity, budget, channel::Refusal};
        let request = channel.request().clone();
        let preflight: Result<_> = (|| {
            let binding = self.authorize(store, &request)?;
            if request.edits == 0 {
                return Ok((binding, Capacity::Ready));
            }
            let layout = self.validate(store)?;
            // Exact edits bypass Samba's shared allowance.
            if self.permits.checking() {
                return Err(unavailable(super::super::BUSY));
            }
            let mut charge = budget::reserve(&request, Some(request.displacement()))?;
            let (metadata, data) = self.permits.outstanding();
            charge.metadata = charge.metadata.saturating_add(metadata);
            if charge.allocate {
                charge.data = charge.data.saturating_add(data);
            }
            let pool = &self.revision.pool;
            let held = BTreeMap::new();
            let mut preferred = self
                .load
                .lock()
                .map_err(|_| unavailable("load accounting unavailable"))?
                .observe(std::time::Instant::now(), request.bytes as u64)?;
            if readiness::qualification_guest()
                && std::path::Path::new("/root/spf/grow-on-write").is_file()
                && request.bytes > 0
            {
                preferred = preferred.saturating_add(super::growth::QUANTUM);
            }
            if self.covers(charge) {
                return Ok((binding, Capacity::Ready));
            }
            let assess = |charge| {
                budget::checked_assess(store, pool, &layout, &self.area, charge, preferred, &held)
            };
            if assess(Recent::ahead(charge))? == Capacity::Ready {
                self.assessed()?;
                return Ok((binding, Capacity::Ready));
            }
            let mut decision = assess(charge)?;
            if let Capacity::Grow(delta) = decision {
                // Defer before entering the part that fences on a failed resize.
                if let Err(e) = super::allow_resize(store, pool) {
                    // The watermark is a preference. Only the current edit has to fit.
                    if super::super::parity::pending(&e)
                        && preferred > charge.data
                        && budget::checked_assess(
                            store, pool, &layout, &self.area, charge, 0, &held,
                        )? == Capacity::Ready
                    {
                        return Ok((binding, Capacity::Ready));
                    }
                    return Err(e);
                }
                // A scheduled turn has no permit yet. All earlier completions
                // have completed their VFS callbacks. No waiting under Store.
                require(
                    self.gate
                        .lock()
                        .map_err(|_| unavailable("writer gate unavailable"))?
                        .live(ticket, &self.epoch),
                    "withdrawn before resize",
                )?;
                let start = std::time::Instant::now();
                let grown = (|| {
                    let next = self.extend(store, &layout, delta, &held)?;
                    require(
                        self.authorize(store, &request)? == binding,
                        "grant changed during growth",
                    )?;
                    self.load
                        .lock()
                        .map_err(|_| unavailable("load accounting unavailable"))?
                        .elapsed(start.elapsed());
                    tracing::info!(%pool, delta, millis = start.elapsed().as_millis() as u64,"Smart writer growth");
                    budget::checked_assess(store, pool, &next, &self.area, charge, 0, &held)
                })();
                if grown.is_err() || matches!(grown, Ok(Capacity::Grow(_))) {
                    fence(pool);
                }
                decision = grown?;
            }
            Ok((binding, decision))
        })();
        let binding = match preflight {
            Ok((binding, Capacity::Ready)) if !channel.too_late() => binding,
            other => {
                let later = matches!(&other, Err(e) if channel.wait_for_disk(e));
                let reason = match other {
                    Ok((_, Capacity::Full)) => Refusal::Full,
                    Ok(_) => Refusal::Busy,
                    Err(_) if later => Refusal::Busy,
                    Err(ref error) => {
                        tracing::warn!(%error, "Smart SMB preflight refused");
                        if error.1 == super::super::BUSY
                            || super::super::parity::pending(error)
                            || self.permits.repeating()
                        {
                            Refusal::Busy
                        } else {
                            Refusal::Denied
                        }
                    }
                };
                // No side effect has been admitted. A retry must reacquire
                // both its turn and its grant after any controller activity.
                self.gate
                    .lock()
                    .map_err(|_| unavailable("writer gate unavailable"))?
                    .finish(ticket, &self.epoch, || {})
                    .map_err(|_| invalid("withdrawn writer"))?;
                if later {
                    return Ok(Some(channel));
                }
                return channel.refuse(reason).map(|()| None);
            }
        };
        let flight = self.permit(ticket, channel)?;
        let mut returned = false;
        let mut left = false;
        let pool = &self.revision.pool;
        let outcome = (|| {
            let Some(completion) = flight.wait()? else {
                left = true;
                return Err(unavailable("Samba left before its turn"));
            };
            returned = true;
            self.worker
                .lock()
                .map_err(|_| unavailable("worker unavailable"))?
                .take();
            super::super::pause("in-flight");
            super::super::failpoint("post-permit-health")?;
            // The share can be withdrawn while Samba writes. The data is still
            // verified for the other folders, but nobody is told it was saved.
            let same = self.authorize(store, &request).is_ok_and(|b| b == binding);
            let mut receipt = None;
            self.complete(store, ticket, request.edits > 0, || {
                receipt = Some(());
                if same {
                    completion.complete();
                } else {
                    tracing::warn!(%pool, folder = %request.folder, "share withdrawn during a write");
                }
            })?;
            receipt.ok_or_else(|| invalid("missing VFS decision"))
        })();
        if left {
            // Samba did not wait for its turn, so nothing was edited.
            self.give_back(ticket);
        } else if let Err(e) = &outcome {
            let pending = returned
                && (super::super::parity::pending(e)
                    || e.0 != NOT_WRITTEN && self.permits.repeating());
            if !pending {
                fence_home(pool, &self.area);
            }
            if returned {
                let mut gate = self
                    .gate
                    .lock()
                    .map_err(|_| unavailable("writer gate unavailable"))?;
                if !gate.drained() {
                    let _ = gate.finish(ticket, &self.epoch, || {});
                }
            } else {
                *self.abandoned.lock().unwrap_or_else(|e| e.into_inner()) = Some(ticket);
                self.end_abandoned();
            }
            if !pending {
                super::super::parity::session::fault_by_fs(
                    &store.journal,
                    pool,
                    &self.area,
                    e.0 == NOT_WRITTEN,
                )?;
            }
        }
        outcome.map(|()| None)
    }

    /// Without a permit nothing can be edited, so a failure ends the turn.
    fn permit(&self, ticket: Ticket, channel: Channel) -> Result<super::channel::Flight> {
        let sent = (|| {
            let gate = self
                .gate
                .lock()
                .map_err(|_| unavailable("writer gate unavailable"))?;
            require(gate.live(ticket, &self.epoch), "writer no longer admitted")?;
            *self
                .worker
                .lock()
                .map_err(|_| unavailable("worker unavailable"))? =
                Some(Arc::new(channel.worker()?));
            channel.permit()
        })();
        if sent.is_err() {
            self.give_back(ticket);
        }
        sent
    }

    // Never wait here: caller may hold the registry lock.
    fn end_abandoned(&self) {
        let mut abandoned = self.abandoned.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ticket) = *abandoned else { return };
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match worker.map_or(Ok(true), |w| w.end()) {
            Ok(true) => {
                self.give_back(ticket);
                *abandoned = None;
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "a save cannot be ended")
            }
        }
    }

    /// End a turn in which nothing is edited any more.
    fn give_back(&self, ticket: Ticket) {
        self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ =
            self.gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .finish(ticket, &self.epoch, || {});
    }
}

use super::super::{IntentMount, readiness};
use super::channel::{Channel, Refusal};
use std::sync::mpsc::RecvTimeoutError;

struct Pending {
    cohort: Arc<Cohort>,
    ticket: Ticket,
    client: Channel,
}

impl Pending {
    /// No permit was sent, so the turn can be released immediately.
    fn refuse(self, reason: crate::operation::Refusal) -> Result<Option<Channel>> {
        let _ = self
            .cohort
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?
            .finish(self.ticket, &self.cohort.epoch, || {});
        if self.client.wait_for_disk(&reason) {
            return Ok(Some(self.client));
        }
        self.client.refuse(Refusal::Busy)?;
        Err(reason)
    }

    fn run(self, mount: IntentMount) -> Result<Option<Channel>> {
        let Self {
            cohort,
            ticket,
            client,
        } = self;
        let pool = &cohort.revision.pool;
        // Never hold the queue or registry lock while acquiring Store.
        let prepared = (|| {
            let store = Store::for_writers(mount)?;
            let (id, _) = readiness::bound_folder(&client.request().folder, client.request().uid)?;
            require(&id == pool, "folder moved while queued")?;
            Ok(store)
        })();
        let mut store = match prepared {
            Ok(v) => v,
            Err(e) => {
                return Self {
                    cohort,
                    ticket,
                    client,
                }
                .refuse(e);
            }
        };
        let waiting = cohort.serve(&mut store, ticket, client)?;
        super::super::boundary("writer-handoff", cohort.head()?.generation);
        Ok(waiting)
    }
}

#[derive(Default)]
struct Queue(Vec<Pending>);
impl Queue {
    fn take(&mut self) -> Option<Pending> {
        while let Some(first) = self.0.first() {
            let cohort = first.cohort.clone();
            if let Some(ticket) = cohort.dispatch() {
                let index = self
                    .0
                    .iter()
                    .position(|p| Arc::ptr_eq(&p.cohort, &cohort) && p.ticket == ticket)?;
                return Some(self.0.remove(index));
            }
            // Only one dispatcher exists. No active turn can be outstanding
            // here. Loss invalidates all waiting sockets for this epoch.
            self.0.retain(|p| !Arc::ptr_eq(&p.cohort, &cohort));
        }
        None
    }
}

fn queue_up(queue: &Mutex<Queue>, client: Channel) -> Result<()> {
    let (pool, folder) = readiness::bound_folder(&client.request().folder, client.request().uid)?;
    let cohort =
        Cohort::lookup_home(&pool, &folder.area).ok_or_else(|| invalid("no active writers"))?;
    if client.request().standing {
        cohort.open_permit(client);
        return Ok(());
    }
    let mut q = queue
        .lock()
        .map_err(|_| unavailable("writer queue unavailable"))?;
    let ticket = if q.0.len() >= 64 {
        Err(Refused::Busy)
    } else {
        cohort.enqueue(client.request())
    };
    match ticket {
        Ok(ticket) => q.0.push(Pending {
            cohort,
            ticket,
            client,
        }),
        Err(reason) => {
            drop(q);
            return client.refuse(if reason == Refused::Busy {
                Refusal::Busy
            } else {
                Refusal::Denied
            });
        }
    }
    Ok(())
}

static WORKERS: std::sync::OnceLock<[std::thread::JoinHandle<()>; 2]> = std::sync::OnceLock::new();

pub(in super::super) fn listening() -> bool {
    WORKERS
        .get()
        .is_some_and(|workers| workers.iter().all(|w| !w.is_finished()))
}

static MOUNT: std::sync::OnceLock<IntentMount> = std::sync::OnceLock::new();

pub(super) fn mount() -> Result<IntentMount> {
    MOUNT
        .get()
        .cloned()
        .ok_or_else(|| unavailable("writer service not started"))
}

pub fn start(mount: IntentMount) -> Result<()> {
    require(readiness::writer_build(), "unqualified writer build")?;
    let _ = MOUNT.set(mount.clone());
    let socket = readiness::socket()?;
    let queue = Arc::new(Mutex::new(Queue::default()));
    let dispatch = queue.clone();
    let (wake, ready) = std::sync::mpsc::sync_channel::<()>(1);
    let dispatcher = std::thread::Builder::new()
        .name("smart-dispatch".into())
        .spawn(move || {
            // Requests that wait for a disk to start. The other folders are
            // served in between.
            let mut waiting: Vec<Channel> = Vec::new();
            loop {
                let woken = if waiting.is_empty() {
                    ready.recv().map_err(|_| RecvTimeoutError::Disconnected)
                } else {
                    ready.recv_timeout(std::time::Duration::from_secs(1))
                };
                if woken == Err(RecvTimeoutError::Disconnected) {
                    return;
                }
                for client in std::mem::take(&mut waiting) {
                    if let Err(e) = queue_up(&dispatch, client) {
                        tracing::warn!(%e,"Smart SMB request refused");
                    }
                }
                loop {
                    // A client must get an answer before it gives up on the server.
                    let lease = super::priority::dispatch();
                    let next = match dispatch.lock() {
                        Ok(mut q) => q.take(),
                        Err(_) => return,
                    };
                    let Some(turn) = next else { break };
                    let served = match &lease {
                        Ok(_) => turn.run(mount.clone()),
                        Err(e) => turn.refuse(e.clone()),
                    };
                    match served {
                        Ok(later) => waiting.extend(later),
                        Err(e) => tracing::warn!(%e,"Smart SMB turn failed"),
                    }
                }
            }
        })
        .map_err(unavailable)?;
    let listener = std::thread::Builder::new()
        .name("smart-smb".into())
        .spawn(move || {
            for connection in socket.incoming() {
                let result = (|| -> Result<()> {
                    queue_up(&queue, Channel::accept(connection.map_err(unavailable)?)?)?;
                    if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) = wake.try_send(()) {
                        return Err(unavailable("writer dispatcher stopped"));
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    tracing::warn!(%e,"Smart SMB request refused");
                }
            }
        })
        .map_err(unavailable)?;
    super::permits::listen()?;
    WORKERS
        .set([dispatcher, listener])
        .map_err(|_| invalid("duplicate writer service"))
}

impl Cohort {
    /// A bounded restore creates new names only. Hold the same exclusive
    /// turn across the copy, the post-sync probe and the final grant check.
    pub(in super::super) fn restore<T>(
        &self,
        store: &Store,
        r: &Request,
        uid: &str,
        publish: bool,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        copy: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let folder = &r.folder;
        if publish {
            self.check_all(store)?;
        }
        let binding = self.authorize(store, r)?;
        require(binding.0 == uid, "share account changed")?;
        let charge = super::budget::reserve(r, Some(0))?;
        // Spend the same verified headroom as an SMB save. Fall back to the
        // exact charge when there is too little space to grant credit.
        if !self.covers(charge) {
            let layout = self.validate(store)?;
            let assess = |cost| {
                super::budget::checked_assess(
                    store,
                    &self.revision.pool,
                    &layout,
                    &self.area,
                    cost,
                    0,
                    &BTreeMap::new(),
                )
            };
            if assess(Recent::ahead(charge))? == super::Capacity::Ready {
                self.assessed()?;
            } else {
                require(
                    assess(charge)? == super::Capacity::Ready,
                    "insufficient restore headroom",
                )?;
            }
        }
        let ticket = {
            let mut gate = self.gate.lock().map_err(|_| invalid("gate unavailable"))?;
            require(
                gate.drained() && gate.permits_folder(folder),
                "writer busy or fenced",
            )?;
            gate.enqueue(
                u128::from_str_radix(folder, 16).map_err(invalid)?,
                r.session,
                r.bytes,
            )
            .map_err(|_| invalid("writer busy"))?;
            let turn = gate.dispatch().ok_or_else(|| invalid("writer fenced"))?;
            gate.restore_cancel = Some(cancelled);
            turn
        };
        let copied = copy();
        let same = self.authorize(store, r).is_ok_and(|v| v == binding);
        self.complete(store, ticket, true, || {})?;
        require(same, "restore access changed")?;
        copied
    }
}

// A journaled rollback is service maintenance. It shares the active
// writer's fence and completion checks without requiring a live SMB grant.
pub(in super::super) fn cleanup_turn<T>(
    store: &Store,
    pool: &str,
    layout: &Layout,
    folder: &super::super::Folder,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    check_no_blocking_intent_jobs(store, pool, &folder.area)?;
    if let Some(cohort) = Cohort::lookup_home(pool, &folder.area) {
        cohort.validate(store)?;
        let ticket = {
            let mut gate = cohort
                .gate
                .lock()
                .map_err(|_| invalid("gate unavailable"))?;
            require(
                gate.drained() && gate.open_for_workloads(),
                "writer busy or fenced",
            )?;
            gate.enqueue(
                u128::from_str_radix(&folder.id, 16).map_err(invalid)?,
                u64::MAX,
                0,
            )
            .map_err(|_| invalid("writer busy"))?;
            gate.dispatch().ok_or_else(|| invalid("writer fenced"))?
        };
        let result = action();
        cohort.complete(store, ticket, true, || {})?;
        return result;
    }
    // Before exports resume, Store serializes maintenance on the private
    // mount. Never reuse an outstanding epoch without its live gate.
    require(
        layout.writer_epoch_for(&folder.area).is_none(),
        "writer fenced",
    )?;
    let root = super::home_mount_path(pool, layout, &folder.area)?;
    let result = action();
    command("btrfs", &["filesystem", "sync", &root])?;
    store.check_home_loss(pool, layout, &folder.area)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCH: &str = "0123456789abcdef0123456789abcdef";
    const FOLDER: &str = "fedcba9876543210fedcba9876543210";

    fn cohort() -> Cohort {
        let mut gate = Gate::default();
        gate.open(EPOCH).unwrap();
        gate.verified(EPOCH, FOLDER).unwrap();
        let rev = Revision {
            pool: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            installation: "cccccccccccccccccccccccccccccccc".into(),
            generation: 1,
            writer_epoch: 1,
            grant_epoch: 1,
            txid: "dddddddddddddddddddddddddddddddd".into(),
            parent: None,
            digest: "0".repeat(64),
            min_reader: 4,
            min_writer: 4,
        };
        Cohort {
            head: Mutex::new(rev.clone()),
            load: Mutex::default(),
            revision: rev,
            area: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            epoch: EPOCH.into(),
            recent: Mutex::default(),
            gate: Mutex::new(gate),
            worker: Mutex::default(),
            abandoned: Mutex::default(),
            permits: Permits::new(),
        }
    }

    #[test]
    fn a_turn_without_a_permit_is_given_back() {
        for lost in [false, true] {
            let cohort = cohort();
            let folder = u128::from_str_radix(FOLDER, 16).unwrap();
            cohort.gate.lock().unwrap().enqueue(folder, 1, 11).unwrap();
            let ticket = cohort.dispatch().unwrap();
            let (mut client, server) = std::os::unix::net::UnixStream::pair().unwrap();
            let frame = format!("SP1 {FOLDER} 11 20000 S-1-5-21-3-4-5-6 3 2 8388608\n");
            std::io::Write::write_all(&mut client, frame.as_bytes()).unwrap();
            let channel = Channel::frame(server).unwrap();
            if lost {
                cohort.gate.lock().unwrap().fence();
            }
            // The client is no running Samba process.
            assert!(cohort.permit(ticket, channel).is_err());
            assert_eq!(std::io::Read::read(&mut client, &mut [0]).unwrap(), 0);
            assert!(cohort.gate.lock().unwrap().drained());
            assert_eq!(cohort.admitting(), !lost);
        }
    }

    #[test]
    fn an_abandoned_turn_ends_with_its_process() {
        let cohort = cohort();
        let folder = u128::from_str_radix(FOLDER, 16).unwrap();
        cohort.gate.lock().unwrap().enqueue(folder, 1, 11).unwrap();
        let ticket = cohort.dispatch().unwrap();
        let mut client = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = rustix::process::Pid::from_child(&client);
        let fd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        *cohort.worker.lock().unwrap() = Some(Arc::new(super::super::channel::Worker(fd)));
        cohort.gate.lock().unwrap().fence();
        assert!(!cohort.close_admission().unwrap());
        assert!(client.try_wait().unwrap().is_none());
        *cohort.abandoned.lock().unwrap() = Some(ticket);
        cohort.end_abandoned();
        assert!(!client.wait().unwrap().success());
        assert!(cohort.close_admission().unwrap());
        assert!(!cohort.admitting());
    }

    #[test]
    fn close_admission_refuses_in_flight_write_without_stranding_gate() {
        let epoch = EPOCH.to_owned();
        let cohort = cohort();
        let folder_id = u128::from_str_radix(FOLDER, 16).unwrap();
        // Enqueue and dispatch a real in-flight write.
        let _t1 = cohort
            .gate
            .lock()
            .unwrap()
            .enqueue(folder_id, 1, 4096)
            .unwrap();
        let inflight = cohort.dispatch().expect("dispatched in-flight ticket");

        // close_admission must refuse while a write is executing and leave the gate usable.
        assert!(!cohort.close_admission().unwrap());
        let t2 = cohort
            .gate
            .lock()
            .unwrap()
            .enqueue(folder_id, 2, 1024)
            .expect("gate must remain open after busy close_admission refusal");

        // Finish both writes; now close_admission must succeed and fence new requests.
        {
            let mut g = cohort.gate.lock().unwrap();
            g.finish(inflight, &epoch, || {}).unwrap();
        }
        let d2 = cohort.dispatch().expect("dispatch second ticket");
        assert_eq!(d2, t2);
        {
            let mut g = cohort.gate.lock().unwrap();
            g.finish(d2, &epoch, || {}).unwrap();
        }
        assert!(cohort.close_admission().unwrap());
        assert_eq!(
            cohort.gate.lock().unwrap().enqueue(folder_id, 3, 512),
            Err(Refused::Closed)
        );
    }
}
