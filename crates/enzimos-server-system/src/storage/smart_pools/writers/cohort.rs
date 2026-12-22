//! Service-lifetime writer authority. Never reconstruct a live gate from an
//! existing open decision. Only the caller that opened it can hand out turns.
use super::super::{
    Layout, Result, Revision, Store, activation, invalid, linux::command, require, unavailable,
};
use super::admission::{Gate, Refused, Ticket};
use super::request::Request;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};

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

/// Verify no unsettled pool/home intent job blocks SMB writer admission or completion (Follow-up #4).
pub(in super::super) fn check_no_blocking_intent_jobs(store: &Store, pool: &str) -> Result<()> {
    require(
        !super::super::crypto::changing(&store.journal, pool)?
            && super::super::parity::reshape::pending_job(&store.journal, pool)?.is_none(),
        "offline parity change in progress",
    )?;
    let pjob_path = format!("pools/{pool}/parity-create-job");
    if store.journal.exists(&pjob_path)? {
        let pjob: Option<super::super::parity::ParityCreateJob> =
            store.journal.single(&pjob_path)?;
        require(
            pjob.is_none(),
            "cannot admit writers while a parity create job is unsettled",
        )?;
    }
    let pejob_path = format!("pools/{pool}/parity-expand-job");
    if store.journal.exists(&pejob_path)? {
        let pejob: Option<super::super::parity::ParityExpandJob> =
            store.journal.single(&pejob_path)?;
        require(
            pejob.is_none(),
            "cannot admit writers while a parity expand job is unsettled",
        )?;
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
    let djob_path = format!("pools/{pool}/device-change-job");
    if store.journal.exists(&djob_path)? {
        let djob: Option<super::super::live_change::DeviceChangeJob> =
            store.journal.single(&djob_path)?;
        require(
            djob.is_none(),
            "cannot admit writers while a device change job is unsettled",
        )?;
    }
    require(
        super::super::cache_replace::pending(store, pool)?.is_none(),
        "cache replacement pending",
    )?;
    let cajob_path = format!("pools/{pool}/cache-attach-job");
    if store.journal.exists(&cajob_path)? {
        let cajob: Option<super::super::ssd_tier::CacheAttachJob> =
            store.journal.single(&cajob_path)?;
        require(
            cajob.is_none(),
            "cannot admit writers while a cache attach job is unsettled",
        )?;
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
            fmrjob.phase == super::super::ssd_tier::FastMirrorReplacePhase::Rebuilding,
            "cannot admit writers while a FastMirror replacement is allocating or cutting over",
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
    grant_epoch: u64,
    gate: Mutex<Gate>,
    worker: Mutex<Option<Arc<super::channel::Worker>>>,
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

#[cfg(test)]
pub(super) fn register_test_live(revision: Revision, area: &str, epoch: &str) -> Arc<Cohort> {
    let pool = revision.pool.clone();
    let grant_epoch = revision.grant_epoch;
    let mut gate = Gate::default();
    let _ = gate.open(epoch);
    let cohort = Arc::new(Cohort {
        head: Mutex::new(revision.clone()),
        revision,
        load: Mutex::new(super::budget::Load::default()),
        area: area.to_owned(),
        epoch: epoch.to_owned(),
        grant_epoch,
        gate: Mutex::new(gate),
        worker: Mutex::new(None),
    });
    let mut reg = POOLS.lock().unwrap_or_else(|e| e.into_inner());
    reg.active.insert((pool, area.to_owned()), cohort.clone());
    cohort
}

#[cfg(test)]
pub(super) fn test_verify_folder(cohort: &Cohort, folder: &str) {
    cohort
        .gate
        .lock()
        .unwrap()
        .verified(&cohort.epoch, folder)
        .unwrap();
}

#[cfg(test)]
pub(super) fn test_begin_writers_with_open(
    store: &mut Store,
    base: &Revision,
    area: &str,
    open_epoch: impl FnOnce(
        &mut Store,
        &Revision,
        &str,
    ) -> Result<(Revision, Option<super::CarriedClean>)>,
) -> Result<Arc<Cohort>> {
    store.begin_writers_inner(base, area, open_epoch)
}

/// Keep the in-memory loss observation effective across an offline scrub,
/// even if both paths return and the incident journal could not be written.
pub(super) fn offline_generation(pool: &str) -> Result<u64> {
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
        self.begin_writers_inner(base, area, |store, base, area| {
            store.open_writer_epoch(base, area)
        })
    }

    fn begin_writers_inner(
        &mut self,
        base: &Revision,
        area: &str,
        open_epoch: impl FnOnce(
            &mut Self,
            &Revision,
            &str,
        ) -> Result<(Revision, Option<super::CarriedClean>)>,
    ) -> Result<Arc<Cohort>> {
        require(
            !super::super::pool_busy(&base.pool),
            "pool is owned by an active storage operation",
        )?;
        // Blocker D: consult the central per-pool admission fence at writer admission.
        self.check_pool_admitted(&base.pool)?;
        // Blocker A & Follow-up #4: enforce all durable intent fences at writer admission.
        check_no_blocking_intent_jobs(self, &base.pool)?;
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
        let (revision, carried_clean) = open_epoch(self, base, area)?;
        let grant_epoch = self.grant_epoch()?;
        let layout = self.verified_layout(&base.pool)?;
        super::super::jobs::verify_layout(&revision, &layout)?;
        let epoch = layout
            .writer_epoch_for(area)
            .ok_or_else(|| invalid("missing writer epoch"))?
            .to_owned();
        let mut gate = Gate::default();
        gate.open(&epoch)
            .map_err(|_| invalid("invalid writer epoch"))?;
        let cohort = Arc::new(Cohort {
            head: Mutex::new(revision.clone()),
            load: Mutex::default(),
            revision: revision.clone(),
            area: area.into(),
            epoch,
            grant_epoch,
            gate: Mutex::new(gate),
            worker: Mutex::default(),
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
                super::super::readiness::advance_writers(base, &revision, &layout)?;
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
        // Only write Clean{next_rev} after validation, unchanged_home,
        // advance_writers and registry insertion all succeed; any earlier
        // failure leaves RenewalRequired{UncleanRestart} on disk.
        if let Some((homes, clean_grant)) = carried_clean {
            self.record_writer_resume(
                &base.pool,
                &super::WriterResume::Clean {
                    revision: Box::new(revision),
                    area: String::new(),
                    folders: std::collections::BTreeSet::new(),
                    homes,
                    grant_epoch: clean_grant,
                },
            )?;
        }
        Ok(cohort)
    }
}

/// Only after fence(), which serializes with issuing A. No gate or
/// registry lock may be held while waiting for the worker to exit.
pub(crate) fn stop_worker(pool: &str) -> Result<()> {
    for c in Cohort::lookup_all(pool) {
        let worker = c
            .worker
            .lock()
            .map_err(|_| unavailable("worker unavailable"))?
            .clone();
        if let Some(w) = worker {
            w.terminate()?;
            tracing::warn!(pool, area = %c.area, "isolated outstanding Samba worker");
        }
    }
    Ok(())
}
impl Cohort {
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
    pub fn lookup(pool: &str) -> Option<Arc<Self>> {
        let pools = POOLS.lock().ok()?;
        pools
            .active
            .iter()
            .find(|((p, _), _)| p == pool)
            .map(|(_, c)| c.clone())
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
        super::super::audit::initial_acl(&self.revision.pool, &layout, folder)?;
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
    pub fn validate(&self, store: &Store) -> Result<Box<Layout>> {
        let pool = &self.revision.pool;
        check_no_blocking_intent_jobs(store, pool)?;
        let l = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&self.head()?, &l)?;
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
                return Ok(l);
            }
            Some(super::WriterHome::FastMirror { home_id, .. }) => {
                let fm = l
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == home_id)
                    .ok_or_else(|| invalid("FastMirror writer home offline"))?;
                super::super::ssd_tier::validate_fast_mirror_for_smb(pool, fm, &store.journal)?;
                return Ok(l);
            }
            Some(super::WriterHome::Area { .. }) => {}
            None => return Err(invalid("writer home offline")),
        }
        activation::writable(pool, &l)?;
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
            super::super::ssd_tier::validate_cache_for_smb(pool, ca, &origin_lv, &root)?;
            return Ok(l);
        }
        let v = activation::probe(pool, &l, a)?;
        require(
            super::eligible(&l, a) && v.status.writable && v.bindings == a.devices,
            "writer device changed",
        )?;
        let allowed_refs: Vec<&str> = v.paths.iter().map(String::as_str).collect();
        require(
            super::super::readiness::verify_mount_backing_device_in_set(&root, &allowed_refs)?,
            "writer root backing device mismatch",
        )?;
        command("btrfs", &["device", "stats", "-c", &root])?;
        Ok(l)
    }
    /// Hold Store through durable verification and the nonblocking release
    /// of the VFS callback. Samba alone controls subsequent reply delivery.
    pub fn complete(&self, store: &Store, ticket: Ticket, release: impl FnOnce()) -> Result<()> {
        let pool = &self.revision.pool;
        let verified = (|| {
            let pre_layout = store.verified_layout(pool)?;
            let root = super::home_mount_path(pool, &pre_layout, &self.area)?;
            command("btrfs", &["filesystem", "sync", &root])?;
            let layout = self.validate(store)?;
            match super::WriterHome::resolve(&layout, &self.area) {
                Some(super::WriterHome::Area { .. }) => {
                    if !super::home_has_attached_cache(&layout, &self.area) {
                        let a = layout
                            .areas
                            .iter()
                            .find(|a| a.fs_uuid == self.area)
                            .ok_or_else(|| invalid("missing completion area"))?;
                        growth_check(pool, &layout, a)?;
                    }
                    store.check_loss(pool)
                }
                Some(super::WriterHome::ParitySet { .. }) => store.check_loss(pool),
                Some(super::WriterHome::FastMirror { .. }) => Ok(()),
                None => Err(invalid("missing completion writer home")),
            }
        })();
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        if let Err(e) = verified {
            if !super::super::parity::pending(&e) {
                gate.fence();
            }
            let _ = gate.finish(ticket, &self.epoch, || {});
            return Err(e);
        }
        gate.finish(ticket, &self.epoch, release)
            .map_err(|_| invalid("writer completion fenced"))
    }
    /// Atomically fence new admission ONLY when no writes are currently executing (Blocker A).
    /// When a write is in flight, returns `Ok(false)` WITHOUT stranding the gate fenced.
    pub(in super::super) fn close_for_maintenance(
        &self,
        _lease: &super::priority::Lease<'_>,
    ) -> Result<bool> {
        Ok(self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?
            .close_for_maintenance())
    }
    pub(in super::super) fn recorded_in(&self, layout: &Layout) -> bool {
        layout.writer_epoch_for(&self.area) == Some(self.epoch.as_str())
    }
    pub(in super::super) fn admitting(&self) -> bool {
        self.gate.lock().is_ok_and(|gate| gate.open_for_workloads())
    }
    pub fn close_admission(&self) -> Result<bool> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        if !gate.drained() && gate.open_for_workloads() {
            return Ok(false);
        }
        gate.fence();
        Ok(gate.drained())
    }
    /// Home-scoped cohort retirement: verifies ONLY this home's replicas before clearing ONLY
    /// this home's durable epoch when siblings remain active, preserving all sibling epochs & shares.
    pub fn retire_home(self: &Arc<Self>, store: &mut Store) -> Result<()> {
        require(self.close_admission()?, "writer still executing")?;
        let pool = &self.revision.pool;
        require(
            Self::lookup_home(pool, &self.area).is_some_and(|c| Arc::ptr_eq(&c, self)),
            "writer cohort changed",
        )?;
        let has_siblings = Self::lookup_all(pool).len() > 1;
        if has_siblings {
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
        require(!l.has_active_writers(), "writer verification incomplete")?;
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

    /// Pool-wide retirement across ALL active home cohorts in `pool` (Blocker fix):
    /// Drains all gates and runs pool-wide `activate_at_start` which verifies EVERY durable writer
    /// home's replicas before clearing ANY epoch. Never clears a sibling epoch without verifying it!
    pub fn retire_all(pool: &str, store: &mut Store) -> Result<()> {
        let active = Self::lookup_all(pool);
        for c in &active {
            require(c.close_admission()?, "writer still executing")?;
        }
        store.activate_at_start(pool)?;
        let l = store.verified_layout(pool)?;
        require(!l.has_active_writers(), "writer verification incomplete")?;
        let mut pools = POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?;
        pools.active.retain(|(p, _), _| p != pool);
        Ok(())
    }

    /// Pool-wide clean shutdown verifying EVERY durable writer home before clearing ANY epoch
    /// (Blocker fix — never lets home A's shutdown clear unverified sibling B's durable epoch!).
    fn clean_shutdown_pool(pool: &str, cohorts: &[Arc<Cohort>], mount: IntentMount) -> Result<()> {
        require(!cohorts.is_empty(), "empty shutdown cohort list")?;
        let mut closed_folders: Vec<(String, std::collections::BTreeSet<String>)> = Vec::new();
        for c in cohorts {
            let (folders, mut drained) = c
                .gate
                .lock()
                .map_err(|_| unavailable("writer gate unavailable"))?
                .begin_clean_close();
            let folders = folders.ok_or_else(|| invalid("writer cohort already fenced"))?;
            for _ in 0..50 {
                if drained {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                drained = c
                    .gate
                    .lock()
                    .map_err(|_| unavailable("writer gate unavailable"))?
                    .drained();
            }
            require(drained, "writer still executing")?;
            require(
                Self::lookup_home(pool, &c.area).is_some_and(|cur| Arc::ptr_eq(&cur, c)),
                "writer cohort changed",
            )?;
            closed_folders.push((c.area.clone(), folders));
        }
        // Release all in-memory locks before contacting Samba.
        super::super::readiness::stop_pool(pool)?;
        let mut store = Store::for_dispatch(mount)?;
        let observed = offline_generation(pool)?;
        store.check_loss(pool)?;
        let head = cohorts[0].head()?;
        for c in cohorts {
            require(c.head()? == head, "sibling cohort heads diverged")?;
        }
        let layout = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&head, &layout)?;
        let durable = layout.active_writer_home_ids();
        require(
            !durable.is_empty() && !activation::degraded(&layout),
            "writer epoch changed during shutdown",
        )?;
        for c in cohorts {
            require(
                layout.writer_epoch_for(&c.area) == Some(c.epoch.as_str()),
                "writer epoch mismatch during shutdown",
            )?;
        }
        super::super::readiness::detach_folders(&layout)?;
        let mut verified = std::collections::BTreeSet::new();
        for a in &layout.areas {
            let root = activation::path(pool, &a.fs_uuid);
            require(
                super::super::linux::mounted(&root, &a.fs_uuid, 5)?,
                "area unmounted before clean close",
            )?;
            command("btrfs", &["filesystem", "sync", &root])?;
            command("mount", &["-o", "remount,ro", &root])?;
            require(
                super::super::linux::mounted(&root, &a.fs_uuid, 5)?
                    && activation::option(&root, "ro")?,
                "clean close remount failed",
            )?;
            if durable.contains(&a.fs_uuid) {
                if let Some(ca) = super::cache_attachment_for_home(&layout, &a.fs_uuid)
                    && matches!(
                        ca.ownership,
                        super::super::ssd_tier::CacheOwnership::Attached { .. }
                    )
                {
                    let m = layout
                        .members
                        .iter()
                        .find(|m| a.legs.contains(&m.records_guid))
                        .ok_or_else(|| invalid("missing cached area origin member"))?;
                    let origin_lv = activation::lv_path(pool, m, &a.fs_uuid);
                    super::super::ssd_tier::validate_cache_for_smb(pool, ca, &origin_lv, &root)?;
                    verified.insert(a.fs_uuid.clone());
                    continue;
                }
                let live = activation::probe(pool, &layout, a)?;
                require(
                    super::eligible(&layout, a)
                        && live.status.writable
                        && live.bindings == a.devices,
                    "writer legs changed during clean close",
                )?;
                let allowed_refs: Vec<&str> = live.paths.iter().map(String::as_str).collect();
                require(
                    super::super::readiness::verify_mount_backing_device_in_set(
                        &root,
                        &allowed_refs,
                    )?,
                    "shutdown root backing device mismatch",
                )?;
                let mut generation = None;
                for member in layout
                    .members
                    .iter()
                    .filter(|m| a.legs.contains(&m.records_guid))
                {
                    super::super::linux::open_pv(member)?
                        .sync_all()
                        .map_err(unavailable)?;
                    let lv = activation::lv_path(pool, member, &a.fs_uuid);
                    let sb = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
                    let (devid, uuid) = activation::super_identity(&sb, &a.fs_uuid)?;
                    require(
                        a.devices
                            .get(&member.records_guid)
                            .is_some_and(|d| d.devid == devid && d.uuid == uuid),
                        "shutdown device changed",
                    )?;
                    let g = super::growth::field(&sb, "generation")?;
                    require(
                        g > 0 && generation.replace(g).is_none_or(|old| old == g),
                        "shutdown replicas disagree",
                    )?;
                    require(
                        super::growth::field(&sb, "log_root")? == 0,
                        "pending log during clean shutdown",
                    )?;
                }
                command("btrfs", &["device", "stats", "-c", &root])?;
                verified.insert(a.fs_uuid.clone());
            }
        }
        for ps in &layout.parity_sets {
            if !durable.contains(&ps.fs_uuid) {
                continue;
            }
            super::super::parity::session::sync_readonly(&store.journal, pool, ps)?;
            super::super::parity::validate_parity_for_smb(&store, pool, &layout, ps)?;
            verified.insert(ps.fs_uuid.clone());
        }
        for fm in &layout.fast_mirrors {
            if !durable.contains(&fm.fs_uuid) {
                continue;
            }
            let root = super::super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id);
            require(
                super::super::linux::mounted(&root, &fm.fs_uuid, 5)?,
                "FastMirror home unmounted before clean close",
            )?;
            command("btrfs", &["filesystem", "sync", &root])?;
            command("mount", &["-o", "remount,ro", &root])?;
            require(
                super::super::linux::mounted(&root, &fm.fs_uuid, 5)?
                    && activation::option(&root, "ro")?,
                "FastMirror clean close remount failed",
            )?;
            super::super::ssd_tier::validate_fast_mirror_for_smb(pool, fm, &store.journal)?;
            verified.insert(fm.fs_uuid.clone());
        }
        // CRITICAL BLOCKER FIX: require EVERY durable writer home verified BEFORE clearing ANY epoch!
        super::require_all_durable_homes_verified(&durable, &verified)?;
        store.check_loss(pool)?;
        require(
            offline_generation(pool)? == observed,
            "loss during clean writer shutdown",
        )?;
        let closed = store.persist_epoch(&head, &layout, None)?;
        store.check_loss(pool)?;
        require(
            offline_generation(pool)? == observed,
            "loss during clean writer shutdown",
        )?;
        let grant_epoch = store.grant_epoch()?;
        let mut homes: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
        for (area, folders) in &closed_folders {
            if !folders.is_empty() {
                homes
                    .entry(area.clone())
                    .or_default()
                    .extend(folders.iter().cloned());
            }
        }
        let resume = if !cohorts.is_empty()
            && cohorts.iter().all(|c| c.grant_epoch <= grant_epoch)
            && !homes.is_empty()
        {
            let (area, folders) = if homes.len() == 1 {
                let (a, fs) = homes.iter().next().unwrap();
                (a.clone(), fs.clone())
            } else {
                (String::new(), std::collections::BTreeSet::new())
            };
            super::WriterResume::Clean {
                revision: Box::new(closed),
                area,
                folders,
                homes,
                grant_epoch,
            }
        } else {
            super::WriterResume::RenewalRequired {
                reason: super::RenewalReason::AccessChanged,
            }
        };
        store.record_writer_resume(pool, &resume)?;
        for a in &layout.areas {
            let root = activation::path(pool, &a.fs_uuid);
            if super::super::linux::mounted(&root, &a.fs_uuid, 5)? {
                command("umount", &[&root])?;
            }
        }
        let mut pools = POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?;
        pools.active.retain(|(p, _), _| p != pool);
        tracing::info!(%pool, homes = verified.len(), "closed all Smart writer epochs cleanly for shutdown");
        Ok(())
    }
}

pub fn shutdown(mount: IntentMount) -> Vec<String> {
    let mut clean = Vec::new();
    let mut by_pool: BTreeMap<String, Vec<Arc<Cohort>>> = BTreeMap::new();
    {
        let Ok(pools) = POOLS.lock() else {
            return clean;
        };
        for ((pool, _area), cohort) in &pools.active {
            by_pool
                .entry(pool.clone())
                .or_default()
                .push(cohort.clone());
        }
    }
    for (pool, cohorts) in by_pool {
        if let Err(e) = Cohort::clean_shutdown_pool(&pool, &cohorts, mount.clone()) {
            tracing::warn!(
                %pool,
                %e,
                "Smart writer clean shutdown incomplete; all durable epochs preserved for offline verification"
            );
        } else {
            clean.push(pool);
        }
    }
    if let Err(e) = super::super::parity::session::shutdown(mount) {
        tracing::warn!(%e,"parity session close incomplete");
    }
    clean
}

fn growth_check(pool: &str, l: &Layout, a: &super::Area) -> Result<()> {
    let (_, live) = super::growth::measure(pool, l, a)?;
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
        super::super::readiness::writer_binding(store, &self.head()?, &layout, r)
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

    /// Serve an already scheduled request under Store. No client chooses
    /// displacement cost. The provider must supply a verified upper bound.
    pub fn serve(
        &self,
        store: &mut Store,
        ticket: Ticket,
        channel: super::channel::Channel,
        displaced: Option<u64>,
    ) -> Result<()> {
        use super::{Capacity, budget, channel::Refusal};
        let request = channel.request().clone();
        let preflight: Result<_> = (|| {
            let binding = self.authorize(store, &request)?;
            if request.edits == 0 {
                return Ok((binding, Capacity::Ready));
            }
            let layout = self.validate(store)?;
            let charge = budget::reserve(&request, displaced)?;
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
            let mut decision =
                budget::checked_assess(store, pool, &layout, &self.area, charge, preferred, &held)?;
            if let Capacity::Grow(delta) = decision {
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
            Ok((binding, Capacity::Ready)) => binding,
            other => {
                let reason = match other {
                    Ok((_, Capacity::Full)) => Refusal::Full,
                    Ok((_, Capacity::Grow(_))) => Refusal::Busy,
                    Err(ref error) => {
                        tracing::warn!(%error, "Smart SMB preflight refused");
                        Refusal::Denied
                    }
                    _ => Refusal::Denied,
                };
                // No side effect has been admitted. A retry must reacquire
                // both its turn and its grant after any controller activity.
                self.gate
                    .lock()
                    .map_err(|_| unavailable("writer gate unavailable"))?
                    .finish(ticket, &self.epoch, || {})
                    .map_err(|_| invalid("withdrawn writer"))?;
                return channel.refuse(reason);
            }
        };
        let mut returned = false;
        let pool = &self.revision.pool;
        let outcome = (|| {
            let flight = {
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
                channel.permit()?
            };
            let completion = flight.wait()?;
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
            self.complete(store, ticket, || {
                receipt = Some(if same {
                    completion.complete()
                } else {
                    tracing::warn!(%pool, folder = %request.folder, "share withdrawn during a write");
                    Ok(())
                });
            })?;
            receipt.ok_or_else(|| invalid("missing VFS decision"))?
        })();
        if let Err(e) = &outcome {
            let pending = returned && super::super::parity::pending(e);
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
            }
            if !pending {
                super::super::parity::session::fault_by_fs(&store.journal, pool, &self.area)?;
            }
        }
        outcome
    }
}

use super::super::{IntentMount, readiness};
use super::channel::{Channel, Refusal};

struct Pending {
    cohort: Arc<Cohort>,
    ticket: Ticket,
    client: Channel,
}

impl Pending {
    fn run(self, mount: IntentMount) -> Result<()> {
        let Self {
            cohort,
            ticket,
            client,
        } = self;
        let pool = &cohort.revision.pool;
        // Never hold the queue or registry lock while acquiring Store.
        let prepared = (|| {
            let store = Store::for_dispatch(mount)?;
            let (id, folder) = readiness::bound_folder(&client.request().folder)?;
            require(&id == pool, "folder moved while queued")?;
            let layout = store.verified_layout(pool)?;
            let cost = client
                .request()
                .displacement(|| super::super::audit::displacement(pool, &layout, &folder))?;
            Ok((store, cost))
        })();
        let (mut store, cost) = match prepared {
            Ok(v) => v,
            Err(e) => {
                // No permit was sent. This turn can be released immediately.
                let _ = cohort
                    .gate
                    .lock()
                    .map_err(|_| unavailable("writer gate unavailable"))?
                    .finish(ticket, &cohort.epoch, || {});
                client.refuse(Refusal::Busy)?;
                return Err(e);
            }
        };
        cohort.serve(&mut store, ticket, client, Some(cost))?;
        super::super::boundary("writer-handoff", cohort.head()?.generation);
        Ok(())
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

static WORKERS: std::sync::OnceLock<[std::thread::JoinHandle<()>; 2]> = std::sync::OnceLock::new();

pub(in super::super) fn listening() -> bool {
    WORKERS
        .get()
        .is_some_and(|workers| workers.iter().all(|w| !w.is_finished()))
}

pub fn start(mount: IntentMount) -> Result<()> {
    require(readiness::writer_build(), "unqualified writer build")?;
    let socket = readiness::socket()?;
    let queue = Arc::new(Mutex::new(Queue::default()));
    let dispatch = queue.clone();
    let (wake, ready) = std::sync::mpsc::sync_channel::<()>(1);
    let dispatcher = std::thread::Builder::new()
        .name("smart-dispatch".into())
        .spawn(move || {
            while ready.recv().is_ok() {
                loop {
                    let Ok(_turn) = super::priority::dispatch() else {
                        return;
                    };
                    let next = match dispatch.lock() {
                        Ok(mut q) => q.take(),
                        Err(_) => return,
                    };
                    let Some(turn) = next else { break };
                    if let Err(e) = turn.run(mount.clone()) {
                        tracing::warn!(%e,"Smart SMB turn failed");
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
                    let client = Channel::accept(connection.map_err(unavailable)?)?;
                    let (pool, folder) = readiness::bound_folder(&client.request().folder)?;
                    let cohort = Cohort::lookup_home(&pool, &folder.area)
                        .ok_or_else(|| invalid("no active writers"))?;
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
                    drop(q);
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
        folder: &str,
        account: &str,
        uid: &str,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        copy: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let r = Request::restore(folder, account)?;
        let binding = self.authorize(store, &r)?;
        require(binding.0 == uid, "share account changed")?;
        let layout = self.validate(store)?;
        let charge = super::budget::reserve(&r, Some(0))?;
        require(
            super::budget::checked_assess(
                store,
                &self.revision.pool,
                &layout,
                &self.area,
                charge,
                0,
                &BTreeMap::new(),
            )? == super::Capacity::Ready,
            "insufficient restore headroom",
        )?;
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
        let same = self.authorize(store, &r).is_ok_and(|v| v == binding);
        self.complete(store, ticket, || {})?;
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
    check_no_blocking_intent_jobs(store, pool)?;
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
        cohort.complete(store, ticket, || {})?;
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
    store.check_loss(pool)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_admission_refuses_in_flight_write_without_stranding_gate() {
        let epoch = "0123456789abcdef0123456789abcdef".to_owned();
        let folder = "fedcba9876543210fedcba9876543210".to_owned();
        let mut gate = Gate::default();
        gate.open(&epoch).unwrap();
        gate.verified(&epoch, &folder).unwrap();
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
        let cohort = Cohort {
            head: Mutex::new(rev.clone()),
            load: Mutex::default(),
            revision: rev,
            area: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            epoch: epoch.clone(),
            grant_epoch: 1,
            gate: Mutex::new(gate),
            worker: Mutex::default(),
        };
        let folder_id = u128::from_str_radix(&folder, 16).unwrap();
        // Enqueue and dispatch a real in-flight write.
        let _t1 = cohort
            .gate
            .lock()
            .unwrap()
            .enqueue(folder_id, 1, 4096)
            .unwrap();
        let inflight = cohort.dispatch().expect("dispatched in-flight ticket");

        // Blocker A: close_admission must refuse while write is executing AND leave gate usable.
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
