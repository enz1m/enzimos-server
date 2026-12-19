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
    active: BTreeMap<String, Arc<Cohort>>,
    generation: BTreeMap<String, u64>,
}
impl Registry {
    fn version(&self, pool: &str) -> u64 {
        self.generation.get(pool).copied().unwrap_or_default()
    }
    fn invalidate(&mut self, pool: &str) {
        let n = self.generation.entry(pool.to_owned()).or_default();
        *n = n.saturating_add(1);
        if let Some(c) = self.active.get(pool) {
            c.gate.lock().unwrap_or_else(|e| e.into_inner()).fence();
        }
    }
    fn unchanged(&self, pool: &str, prior: u64) -> bool {
        prior != u64::MAX && self.version(pool) == prior && !self.active.contains_key(pool)
    }
}
static POOLS: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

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

/// Keep the in-memory loss observation effective across an offline scrub,
/// even if both paths return and the incident journal could not be written.
pub(super) fn offline_generation(pool: &str) -> Result<u64> {
    let registry = POOLS
        .lock()
        .map_err(|_| unavailable("writer registry unavailable"))?;
    if let Some(cohort) = registry.active.get(pool) {
        require(cohort.close_admission()?, "unconfirmed writer completion")?;
    }
    let generation = registry.version(pool);
    require(generation != u64::MAX, "loss generation exhausted")?;
    Ok(generation)
}

impl Store {
    /// Store is already exclusive and no worker may run while opening.
    pub fn begin_writers(&mut self, base: &Revision, area: &str) -> Result<Arc<Cohort>> {
        require(
            !super::super::pool_busy(&base.pool),
            "pool is owned by an active storage operation",
        )?;
        // Blocker D: consult the central per-pool admission fence at writer admission.
        self.check_pool_admitted(&base.pool)?;
        // Blocker A: enforce durable M-B1 fences at writer admission too.
        let pjob_path = format!("pools/{}/parity-create-job", base.pool);
        if self.journal.exists(&pjob_path)? {
            let pjob: Option<super::super::parity::ParityCreateJob> =
                self.journal.single(&pjob_path)?;
            require(
                pjob.is_none(),
                "cannot open writers while a parity create job is unsettled",
            )?;
        }
        let djob_path = format!("pools/{}/device-change-job", base.pool);
        if self.journal.exists(&djob_path)? {
            let djob: Option<super::super::live_change::DeviceChangeJob> =
                self.journal.single(&djob_path)?;
            require(
                djob.is_none(),
                "cannot open writers while a device change job is unsettled",
            )?;
        }
        let before = {
            let pools = POOLS
                .lock()
                .map_err(|_| unavailable("writer registry unavailable"))?;
            require(
                !pools.active.contains_key(&base.pool),
                "previous writer cohort remains",
            )?;
            pools.version(&base.pool)
        };
        let revision = self.open_writer_epoch(base, area)?;
        let grant_epoch = self.grant_epoch()?;
        let layout = self.verified_layout(&base.pool)?;
        super::super::jobs::verify_layout(&revision, &layout)?;
        let (epoch, home) = layout
            .writers_active
            .as_ref()
            .ok_or_else(|| invalid("missing writer epoch"))?;
        require(home == area, "writer home changed")?;
        let mut gate = Gate::default();
        gate.open(epoch)
            .map_err(|_| invalid("invalid writer epoch"))?;
        let cohort = Arc::new(Cohort {
            head: Mutex::new(revision.clone()),
            load: Mutex::default(),
            revision,
            area: area.into(),
            epoch: epoch.clone(),
            grant_epoch,
            gate: Mutex::new(gate),
            worker: Mutex::default(),
        });
        // A loss observed while opening must also invalidate the pending
        // gate, even if its incident write fails and both paths return.
        cohort.validate(self)?;
        let mut pools = POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?;
        require(
            pools.unchanged(&base.pool, before),
            "writer opening interrupted by loss",
        )?;
        pools.active.insert(base.pool.clone(), cohort.clone());
        Ok(cohort)
    }
}

/// Only after fence(), which serializes with issuing A. No gate or
/// registry lock may be held while waiting for the worker to exit.
pub(crate) fn stop_worker(pool: &str) -> Result<()> {
    if let Some(c) = Cohort::lookup(pool) {
        let worker = c
            .worker
            .lock()
            .map_err(|_| unavailable("worker unavailable"))?
            .clone();
        if let Some(w) = worker {
            w.terminate()?;
            tracing::warn!(pool, "isolated outstanding Samba worker");
        }
    }
    Ok(())
}
impl Cohort {
    pub fn lookup(pool: &str) -> Option<Arc<Self>> {
        POOLS.lock().ok()?.active.get(pool).cloned()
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
        super::super::audit::initial_acl(&self.revision.pool, folder)?;
        self.validate(store)?;
        self.gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?
            .verified(&self.epoch, &folder.id)
            .map_err(|_| invalid("writer setup interrupted"))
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
        let l = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&self.head()?, &l)?;
        require(
            l.writers_active
                .as_ref()
                .is_some_and(|(id, area)| id == &self.epoch && area == &self.area),
            "stale writer capability",
        )?;
        activation::writable(pool, &l)?;
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == self.area)
            .ok_or_else(|| invalid("writer area offline"))?;
        let v = activation::probe(pool, &l, a)?;
        require(
            super::eligible(&l, a) && v.status.writable && v.bindings == a.devices,
            "writer device changed",
        )?;
        command(
            "btrfs",
            &["device", "stats", "-c", &activation::path(pool, &self.area)],
        )?;
        Ok(l)
    }
    /// Hold Store through durable verification and the nonblocking release
    /// of the VFS callback. Samba alone controls subsequent reply delivery.
    pub fn complete(&self, store: &Store, ticket: Ticket, release: impl FnOnce()) -> Result<()> {
        let pool = &self.revision.pool;
        let verified = (|| {
            let root = activation::path(pool, &self.area);
            command("btrfs", &["filesystem", "sync", &root])?;
            let layout = self.validate(store)?;
            let a = layout
                .areas
                .iter()
                .find(|a| a.fs_uuid == self.area)
                .ok_or_else(|| invalid("missing completion area"))?;
            growth_check(pool, &layout, a)?;
            store.check_loss(pool)
        })();
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        if let Err(e) = verified {
            gate.fence();
            let _ = gate.finish(ticket, &self.epoch, || {});
            return Err(e);
        }
        gate.finish(ticket, &self.epoch, release)
            .map_err(|_| invalid("writer completion fenced"))
    }
    /// Atomically fence new admission ONLY when no writes are currently executing (Blocker A).
    /// When a write is in flight, returns `Ok(false)` WITHOUT stranding the gate fenced.
    pub fn close_admission(&self) -> Result<bool> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        if !gate.drained() {
            return Ok(false);
        }
        gate.fence();
        Ok(true)
    }
    pub fn retire(self: &Arc<Self>, store: &mut Store) -> Result<()> {
        require(self.close_admission()?, "writer still executing")?;
        let pool = &self.revision.pool;
        require(
            Self::lookup(pool).is_some_and(|c| Arc::ptr_eq(&c, self)),
            "writer cohort changed",
        )?;
        store.activate_at_start(pool)?;
        let l = store.verified_layout(pool)?;
        require(l.writers_active.is_none(), "writer verification incomplete")?;
        POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?
            .active
            .remove(pool);
        Ok(())
    }

    fn clean_shutdown(self: &Arc<Self>, mount: IntentMount) -> Result<()> {
        let pool = &self.revision.pool;
        let (folders, mut drained) = self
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
            drained = self
                .gate
                .lock()
                .map_err(|_| unavailable("writer gate unavailable"))?
                .drained();
        }
        require(drained, "writer still executing")?;
        require(
            Self::lookup(pool).is_some_and(|c| Arc::ptr_eq(&c, self)),
            "writer cohort changed",
        )?;
        // Release all in-memory locks before contacting Samba.
        super::super::readiness::stop_pool(pool)?;
        let mut store = Store::for_dispatch(mount)?;
        let observed = offline_generation(pool)?;
        store.check_loss(pool)?;
        let head = self.head()?;
        let layout = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&head, &layout)?;
        require(
            layout
                .writers_active
                .as_ref()
                .is_some_and(|(id, area)| id == &self.epoch && area == &self.area)
                && !activation::degraded(&layout),
            "writer epoch changed during shutdown",
        )?;
        super::super::readiness::detach_folders(&layout)?;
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
            if a.fs_uuid == self.area {
                let live = activation::probe(pool, &layout, a)?;
                require(
                    super::eligible(&layout, a)
                        && live.status.writable
                        && live.bindings == a.devices,
                    "writer legs changed during clean close",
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
            }
        }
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
        let resume = if store.grant_epoch()? == self.grant_epoch && !folders.is_empty() {
            super::WriterResume::Clean {
                revision: Box::new(closed),
                area: self.area.clone(),
                folders,
                grant_epoch: self.grant_epoch,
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
        POOLS
            .lock()
            .map_err(|_| unavailable("writer registry unavailable"))?
            .active
            .remove(pool);
        tracing::info!(%pool, "closed Smart writer epoch cleanly for shutdown");
        Ok(())
    }
}

pub fn shutdown(mount: IntentMount) {
    let active: Vec<(String, Arc<Cohort>)> = {
        let Ok(pools) = POOLS.lock() else { return };
        pools
            .active
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    for (pool, cohort) in active {
        if let Err(e) = cohort.clean_shutdown(mount.clone()) {
            tracing::warn!(
                %pool,
                %e,
                "Smart writer clean shutdown incomplete; renewal will be required"
            );
        }
    }
}

fn growth_check(pool: &str, l: &Layout, a: &super::Area) -> Result<()> {
    let (_, live) = super::growth::measure(pool, l, a)?;
    require(live.bindings == a.devices, "completion geometry changed")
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
            let mut decision = budget::assess(pool, &layout, &self.area, charge, preferred, &held)?;
            if let Capacity::Grow(delta) = decision {
                // A scheduled turn has no permit yet. All earlier completions
                // have completed their VFS callbacks. No waiting under Store.
                let current = self.head()?;
                require(
                    self.gate
                        .lock()
                        .map_err(|_| unavailable("writer gate unavailable"))?
                        .live(ticket, &self.epoch),
                    "withdrawn before resize",
                )?;
                let start = std::time::Instant::now();
                let grown = (|| {
                    let head = store.extend_home(&current, &self.area, delta, &held, &layout)?;
                    require(
                        head.generation == current.generation + 1
                            && head.parent.as_ref() == Some(&current.digest),
                        "growth decision changed",
                    )?;
                    let next = store.verified_layout(pool)?;
                    super::super::jobs::verify_layout(&head, &next)?;
                    require(
                        next.writers_active == layout.writers_active
                            && next.folders == layout.folders,
                        "growth changed writer scope",
                    )?;
                    readiness::advance_writers(&current, &head, &next)?;
                    *self
                        .head
                        .lock()
                        .map_err(|_| unavailable("writer head unavailable"))? = head;
                    require(
                        self.authorize(store, &request)? == binding,
                        "grant changed during growth",
                    )?;
                    self.load
                        .lock()
                        .map_err(|_| unavailable("load accounting unavailable"))?
                        .elapsed(start.elapsed());
                    tracing::info!(%pool, delta, millis = start.elapsed().as_millis() as u64,"Smart writer growth");
                    budget::assess(pool, &next, &self.area, charge, 0, &held)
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
            self.worker
                .lock()
                .map_err(|_| unavailable("worker unavailable"))?
                .take();
            super::super::pause("in-flight");
            require(
                self.authorize(store, &request)? == binding,
                "share or account changed",
            )?;
            let mut receipt = None;
            self.complete(store, ticket, || receipt = Some(completion.complete()))?;
            receipt.ok_or_else(|| invalid("missing VFS decision"))?
        })();
        if outcome.is_err() {
            // Uncertain worker state. A missing completion cannot release
            // an active charge. Require withdrawal and verification.
            fence(&self.revision.pool);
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
            let cost = client
                .request()
                .displacement(|| super::super::audit::displacement(pool, &folder))?;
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
                    let (pool, _) = readiness::bound_folder(&client.request().folder)?;
                    let cohort =
                        Cohort::lookup(&pool).ok_or_else(|| invalid("no active writers"))?;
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
