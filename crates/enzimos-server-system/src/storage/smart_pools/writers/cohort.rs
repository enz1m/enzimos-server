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
    pub area: String,
    epoch: String,
    gate: Mutex<Gate>,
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
            revision,
            area: area.into(),
            epoch: epoch.clone(),
            gate: Mutex::new(gate),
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

impl Cohort {
    pub fn lookup(pool: &str) -> Option<Arc<Self>> {
        POOLS.lock().ok()?.active.get(pool).cloned()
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
    pub fn validate(&self, store: &Store) -> Result<Box<Layout>> {
        let pool = &self.revision.pool;
        let l = store.verified_layout(pool)?;
        super::super::jobs::verify_layout(&self.revision, &l)?;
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
    /// Keep Store until the broker has observed the queue handoff. The
    /// callback only transfers an already prepared response, without waiting.
    pub fn complete(&self, store: &Store, ticket: Ticket, queue: impl FnOnce()) -> Result<()> {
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
        gate.finish(ticket, &self.epoch, queue)
            .map_err(|_| invalid("writer completion fenced"))
    }
    /// Stop new admission before waiting for a worker or taking Store.
    pub fn close_admission(&self) -> Result<bool> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| unavailable("writer gate unavailable"))?;
        gate.fence();
        Ok(gate.drained())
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
        let layout = self.validate(store)?;
        super::super::readiness::writer_binding(store, &self.revision, &layout, r)
    }
}

impl Cohort {
    /// Serve an already scheduled request under Store. No client chooses
    /// displacement cost. The provider must supply a verified upper bound.
    pub fn serve(
        &self,
        store: &Store,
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
            let decision = budget::assess(
                &self.revision.pool,
                &layout,
                &self.area,
                charge,
                0,
                &Default::default(),
            )?;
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
                channel.permit()?
            };
            let completion = flight.wait()?;
            require(
                self.authorize(store, &request)? == binding,
                "share or account changed",
            )?;
            let mut receipt = None;
            self.complete(store, ticket, || receipt = Some(completion.queue()))?;
            receipt
                .ok_or_else(|| invalid("missing queue decision"))??
                .confirm()
        })();
        if outcome.is_err() {
            // Uncertain worker state. A missing completion cannot release
            // an active charge. Require withdrawal and verification.
            fence(&self.revision.pool);
        }
        outcome
    }
}

/// The first client used for qualification is synchronous. Keep the listener
/// outside Store and apply the same dispatch checks as a queued turn.
pub fn start(mount: super::super::IntentMount) -> Result<()> {
    use super::super::readiness;
    require(readiness::qualification_guest(), "unqualified writer build")?;
    let socket = readiness::socket()?;
    std::thread::Builder::new()
        .name("smart-smb".into())
        .spawn(move || {
            for connection in socket.incoming() {
                let result = (|| -> Result<()> {
                    let client = super::channel::Channel::accept(connection.map_err(unavailable)?)?;
                    let (pool, folder) = readiness::bound_folder(&client.request().folder)?;
                    let cohort =
                        Cohort::lookup(&pool).ok_or_else(|| invalid("no active writers"))?;
                    let store = Store::open(mount.clone())?;
                    let cost = client
                        .request()
                        .displacement(|| super::super::audit::displacement(&pool, &folder))?;
                    let ticket = cohort
                        .enqueue(client.request())
                        .map_err(|_| invalid("admission unavailable"))?;
                    require(cohort.dispatch() == Some(ticket), "unexpected pending turn")?;
                    cohort.serve(&store, ticket, client, Some(cost))?;
                    super::super::boundary("writer-handoff", cohort.revision.generation);
                    Ok(())
                })();
                if let Err(e) = result {
                    tracing::warn!(%e,"Smart SMB request refused");
                }
            }
        })
        .map_err(unavailable)?;
    Ok(())
}
