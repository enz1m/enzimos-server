//! `dev.enzim.ServerSystem1` on the system bus.

use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use zbus::object_server::SignalEmitter;

use crate::operation::{Record, Refusal, Store};
use crate::provider::Registry;
use crate::query::Queries;

pub const BUS_NAME: &str = "dev.enzim.ServerSystem1";
pub const OBJECT_PATH: &str = "/dev/enzim/ServerSystem1";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "dev.enzim.ServerSystem1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The caller is not allowed to use this service.
    AccessDenied(String),
    /// The request was refused; the message starts with a stable code.
    Refused(String),
}

impl From<Refusal> for Error {
    fn from(r: Refusal) -> Self {
        Error::Refused(r.to_string())
    }
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    })
}

/// How long busy pools are shown as they last were. After that something is
/// wrong, and the old state could hide it.
const LAST_KNOWN: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone)]
pub struct Service {
    store: Arc<Mutex<Store>>,
    registry: Registry,
    queries: Queries,
    storage: Option<crate::storage::state::StateFiles>,
    smart_mount: Option<crate::storage::smart_pools::IntentMount>,
    /// The last complete status of the Smart Pools, shown while they change.
    smart_status: Arc<Mutex<Option<(std::time::Instant, Value)>>>,
    apps: Option<crate::apps::Apps>,
    vms: Option<crate::vms::Vms>,
    allowed_uids: Arc<Vec<u32>>,
    queue: mpsc::UnboundedSender<Work>,
    clock: Clock,
}

impl Service {
    /// Creates the service and the worker future that runs queued operations.
    /// Spawn the worker on the same runtime after the object is served, and
    /// give it the connection so it can emit change signals.
    pub fn new(store: Store, registry: Registry, allowed_uids: Vec<u32>) -> (Self, Worker) {
        Self::with_clock(store, registry, allowed_uids, system_clock())
    }

    pub fn with_clock(
        store: Store,
        registry: Registry,
        allowed_uids: Vec<u32>,
        clock: Clock,
    ) -> (Self, Worker) {
        let (queue, receiver) = mpsc::unbounded_channel();
        for id in store.queued() {
            let _ = queue.send(Work::Queued(id));
        }
        let service = Self {
            store: Arc::new(Mutex::new(store)),
            registry,
            queries: Queries::default(),
            storage: None,
            smart_mount: None,
            smart_status: Arc::default(),
            apps: None,
            vms: None,
            allowed_uids: Arc::new(allowed_uids),
            queue,
            clock,
        };
        (service.clone(), Worker { service, receiver })
    }

    pub fn with_queries(mut self, queries: Queries) -> Self {
        crate::hardware::restore();
        self.queries = queries;
        self
    }

    pub fn with_vms(mut self, vms: crate::vms::Vms) -> Self {
        self.vms = Some(vms);
        self
    }

    pub fn with_apps(mut self, apps: crate::apps::Apps) -> Self {
        self.apps = Some(apps);
        self
    }

    pub fn with_smart_mount(
        mut self,
        mount: Option<crate::storage::smart_pools::IntentMount>,
    ) -> Self {
        self.smart_mount = mount;
        self
    }

    pub fn with_storage(mut self, state: crate::storage::state::StateFiles) -> Self {
        self.storage = Some(state);
        self
    }

    async fn answer(&self, name: &str, params: Value) -> Result<Value, Error> {
        let query = self
            .queries
            .get(name)
            .ok_or_else(|| Error::Refused(format!("unknown-query: {name}")))?;
        Ok(tokio::task::spawn_blocking(move || query.run(&params))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??)
    }

    /// The Smart Pools and the operation that is changing them. A pool in the
    /// middle of a change reads as damaged, so its state from before is shown.
    /// Checks only read, so the pools stay current beside them.
    async fn smart_status(&self) -> Result<Value, Error> {
        let running = async || self.store.lock().await.smart_activity();
        let checks = |activity: &Value| {
            matches!(
                activity["kind"].as_str(),
                Some("smart-pool-scrub" | "smart-parity-set-scrub")
            )
        };
        let settled = |status: &Value| {
            status["pools"]
                .as_array()
                .is_some_and(|pools| pools.iter().all(|p| p["job"].is_null()))
        };
        let mut activity = running().await;
        if activity.as_ref().is_none_or(checks) {
            let wait = if self.smart_status.lock().await.is_some() {
                3
            } else {
                20
            };
            let answer = self
                .answer("smart-pool-status", json!({"waitSeconds": wait}))
                .await;
            let before = activity;
            activity = running().await;
            match (answer, &activity) {
                (Ok(mut status), None) => {
                    if let Some((_, known)) = &*self.smart_status.lock().await {
                        crate::storage::smart_pools::backend::keep_inventory(&mut status, known);
                    }
                    if before.is_none() {
                        *self.smart_status.lock().await =
                            Some((std::time::Instant::now(), status.clone()));
                    }
                    return Ok(status);
                }
                (Err(e), None) => {
                    let busy = matches!(&e, Error::Refused(m) if m.ends_with(crate::storage::smart_pools::BUSY));
                    let known = self.smart_status.lock().await.clone();
                    return match known.filter(|(at, _)| busy && at.elapsed() < LAST_KNOWN) {
                        Some((_, mut status)) => {
                            status["busy"] = json!(true);
                            Ok(status)
                        }
                        None => Err(e),
                    };
                }
                (Ok(mut status), Some(now)) if checks(now) && settled(&status) => {
                    if let Some((_, known)) = &*self.smart_status.lock().await {
                        crate::storage::smart_pools::backend::keep_inventory(&mut status, known);
                    }
                    *self.smart_status.lock().await =
                        Some((std::time::Instant::now(), status.clone()));
                    status["activity"] = now.clone();
                    return Ok(status);
                }
                _ => {}
            }
        }
        let known = self.smart_status.lock().await.clone();
        let mut status = match known {
            Some((_, status)) => status,
            None => self
                .answer("smart-pool-status", json!({}))
                .await
                .unwrap_or_else(|_| json!({"supported":true,"version":2,"pools":[]})),
        };
        status["activity"] = json!(activity);
        Ok(status)
    }

    fn backup_parts(
        &self,
    ) -> Result<(crate::storage::state::StateFiles, crate::apps::Apps), Error> {
        match (&self.storage, &self.apps) {
            (Some(s), Some(a)) => Ok((s.clone(), a.clone())),
            _ => Err(Error::Refused("unavailable: no storage here".into())),
        }
    }

    async fn check_caller(
        &self,
        header: &zbus::message::Header<'_>,
        connection: &zbus::Connection,
    ) -> Result<(), Error> {
        let sender = header
            .sender()
            .ok_or_else(|| Error::AccessDenied("unknown caller".into()))?
            .to_owned();
        let dbus = zbus::fdo::DBusProxy::new(connection).await?;
        let uid = dbus
            .get_connection_unix_user(zbus::names::BusName::Unique(sender))
            .await
            .map_err(|e| Error::AccessDenied(e.to_string()))?;
        if uid == 0 || self.allowed_uids.contains(&uid) {
            Ok(())
        } else {
            tracing::warn!(uid, "refused a caller");
            Err(Error::AccessDenied(
                "this caller may not use the server's system service".into(),
            ))
        }
    }

    fn public(record: &Record) -> String {
        serde_json::to_string(record).expect("records serialize")
    }
}

static CLOSING: OnceLock<mpsc::UnboundedSender<String>> = OnceLock::new();

pub(crate) fn closing(path: &str) {
    crate::files::search::closing(path);
    if let Some(sender) = CLOSING.get() {
        let _ = sender.send(path.to_owned());
    }
}

impl Service {
    /// The record could not be written, and nobody else would start it.
    fn queue_again(&self, id: String) {
        let queue = self.queue.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let _ = queue.send(Work::Queued(id));
        });
    }
}

enum Work {
    Queued(String),
    Started(Box<Record>),
}

/// Runs queued operations one at a time, except for pool checks. Those hold
/// their own claim on the pool. So does preparing new room or a new disk.
pub struct Worker {
    service: Service,
    receiver: mpsc::UnboundedReceiver<Work>,
}

impl Worker {
    pub async fn run(mut self, connection: zbus::Connection) {
        let emitter = SignalEmitter::new(&connection, OBJECT_PATH).expect("valid object path");
        let (sender, mut closing) = mpsc::unbounded_channel();
        let _ = CLOSING.set(sender);
        tokio::spawn({
            let emitter = emitter.to_owned();
            async move {
                while let Some(path) = closing.recv().await {
                    let _ = Service::closing(&emitter, &path).await;
                }
            }
        });
        while let Some(work) = self.receiver.recv().await {
            let record = match work {
                Work::Started(record) => *record,
                Work::Queued(id) => {
                    let service = &self.service;
                    let now = (service.clock)();
                    let mut store = service.store.lock().await;
                    let scheduled = store.get(&id).is_some_and(|r| {
                        r.state == crate::State::Queued && r.is_scheduled_update()
                    });
                    if scheduled && crate::update::scheduled_admission().is_err() {
                        let deferred = store.defer_scheduled_update(&id, now);
                        drop(store);
                        match deferred {
                            Ok(_) => {
                                let _ = Service::changed(&emitter, &id, "cancelled").await;
                            }
                            Err(Refusal("storage-failed", _)) => service.queue_again(id),
                            Err(_) => {}
                        }
                        continue;
                    }
                    let started = store.start(&id, now);
                    drop(store);
                    match started {
                        Ok(record) => record,
                        Err(Refusal("plan-expired", _)) => {
                            let _ = Service::changed(&emitter, &id, "failed").await;
                            continue;
                        }
                        Err(Refusal("storage-failed", _)) => {
                            service.queue_again(id);
                            continue;
                        }
                        // Cancelled or already handled.
                        Err(_) => continue,
                    }
                }
            };
            let id = record.id.clone();
            let scheduled = record.is_scheduled_update();
            // Replacement takes CHANGE itself once the journal is available.
            let beside = record.is_check() || record.replaces_disk();
            let long = record.clone();
            let _ = Service::changed(&emitter, &id, "running").await;
            let work = perform(self.service.clone(), emitter.to_owned(), record);
            if beside {
                tokio::spawn(work);
            } else {
                let _guard = if scheduled || long.is_snapshot() {
                    None
                } else if let Ok(free) = crate::apps::backup::CHANGE.try_lock() {
                    Some(free)
                } else {
                    let store = &self.service.store;
                    let now = (self.service.clock)();
                    let _ = store.lock().await.progress(&id, "planned", now);
                    let turn = crate::apps::backup::CHANGE.lock().await;
                    let now = (self.service.clock)();
                    let _ = store.lock().await.progress(&id, "starting", now);
                    Some(turn)
                };
                let mut work = tokio::spawn(work);
                loop {
                    tokio::select! {
                        _ = &mut work => break,
                        () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                            if long.is_preparing_disks() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn perform(
    service: Service,
    emitter: SignalEmitter<'static>,
    record: crate::operation::Record,
) {
    let id = record.id.clone();
    let Some(provider) = service.registry.get(&record.operation) else {
        let _ = service.store.lock().await.finish(
            &id,
            Err(Refusal("unknown-operation", record.operation.clone())),
            (service.clock)(),
        );
        let _ = Service::changed(&emitter, &id, "failed").await;
        return;
    };
    let progress_store = service.store.clone();
    let progress_clock = service.clock.clone();
    let progress_id = id.clone();
    let handle = tokio::runtime::Handle::current();
    let progress = Arc::new(move |step: &str| {
        let store = progress_store.clone();
        let (id, step, now) = (progress_id.clone(), step.to_owned(), progress_clock());
        handle.spawn(async move {
            let _ = store.lock().await.progress(&id, &step, now);
        });
    });
    let scheduled = record.is_scheduled_update();
    let mut plan = record.plan;
    if scheduled {
        plan["scheduled"] = Value::Bool(true);
    }
    let outcome = provider.run(plan, progress).await;
    if scheduled && matches!(outcome, Err(Refusal("server-busy", _))) {
        if service
            .store
            .lock()
            .await
            .defer_scheduled_update(&id, (service.clock)())
            .is_ok()
        {
            let _ = Service::changed(&emitter, &id, "cancelled").await;
        }
        return;
    }
    if let Err(e) = &outcome {
        tracing::warn!(id, operation = record.operation, %e, "operation failed");
    }
    let finished = {
        let mut store = service.store.lock().await;
        store.finish(&id, outcome, (service.clock)()).or_else(|e| {
            let Some(done) = store
                .get(&id)
                .filter(|r| matches!(r.state, crate::State::Completed | crate::State::Failed))
                .cloned()
            else {
                return Err(e);
            };
            tracing::warn!(id, %e, "retrying operation receipt in background");
            let receipts = service.store.clone();
            let receipt = done.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    if receipts.lock().await.retry_receipt(&receipt).is_ok() {
                        break;
                    }
                }
            });
            Ok(done)
        })
    };
    match finished {
        Ok(record) => {
            tracing::info!(id, operation = record.operation, actor = record.actor, state = ?record.state, "operation finished");
            let state = if record.state == crate::State::Completed {
                "completed"
            } else {
                "failed"
            };
            let _ = Service::changed(&emitter, &id, state).await;
        }
        Err(e) => tracing::error!(id, %e, "cannot record the outcome"),
    }
}

#[zbus::interface(name = "dev.enzim.ServerSystem1")]
impl Service {
    /// The operations this service offers, as JSON: `{"operations": [...]}`.
    async fn get_capabilities(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        Ok(json!({ "schema": 1, "operations": self.registry.names(), "queries": self.queries.names() }).to_string())
    }

    /// Plans `operation` with JSON `params` for `actor`. Returns the record
    /// as JSON; review its `plan` and submit it by `planSha256`.
    async fn plan(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request_id: String,
        operation: String,
        params: String,
        actor: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let provider = self
            .registry
            .get(&operation)
            .ok_or_else(|| Error::Refused(format!("unknown-operation: {operation}")))?;
        let mut params: Value = serde_json::from_str(&params)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        if actor.is_empty() || actor.len() > 64 {
            return Err(Error::Refused("request-invalid: actor".into()));
        }
        if operation == "smart-pool-job-control" && params["action"] == "copy-retired-folder" {
            params["recipient"] = Value::String(actor.clone());
            params["copy"] = Value::String(request_id.clone());
        }
        let now = (self.clock)();
        // A repeated request returns its first plan without planning again.
        if let Some(existing) = self.store.lock().await.get(&request_id).cloned()
            && existing.operation == operation
            && existing.actor == actor
        {
            return Ok(Self::public(&existing));
        }
        let preview = operation == "system-update" && params["preview"] == true;
        if preview {
            params.as_object_mut().unwrap().remove("preview");
        }
        let reviewed = if operation == "system-update" {
            params
                .as_object_mut()
                .and_then(|object| object.remove("reviewed"))
        } else {
            None
        };
        let plan = tokio::task::spawn_blocking(move || provider.plan(&params))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        if preview || reviewed.is_some_and(|digest| digest != crate::operation::plan_digest(&plan))
        {
            return Ok(Self::public(&Store::preview(
                &request_id,
                &operation,
                &actor,
                plan,
                now,
            )));
        }
        let record = self
            .store
            .lock()
            .await
            .plan(&request_id, &operation, &actor, plan, now)?;
        Ok(Self::public(&record))
    }

    /// Queues a planned operation. `plan_sha256` must match the reviewed plan.
    async fn submit(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        request_id: String,
        plan_sha256: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let mut store = self.store.lock().await;
        if crate::update::reset::committed() {
            return Err(Error::Refused("reset-pending: restarting".into()));
        }
        let before = store.get(&request_id).map(|r| r.state);
        let record = match store.dispatch(&request_id, &plan_sha256, (self.clock)()) {
            Err(error)
                if store.get(&request_id).is_some_and(|r| {
                    r.operation == "system-update"
                        && r.state == crate::State::Planned
                        && !r.is_scheduled_update()
                }) =>
            {
                store.cancel(&request_id, (self.clock)())?;
                return Err(error.into());
            }
            result => result?,
        };
        let queued = record.state == crate::State::Queued;
        if before == Some(crate::State::Planned) {
            let work = if queued {
                Work::Queued(request_id.clone())
            } else {
                Work::Started(Box::new(record.clone()))
            };
            let _ = self.queue.send(work);
        }
        drop(store);
        if queued && before == Some(crate::State::Planned) {
            let _ = Self::changed(&emitter, &request_id, "queued").await;
        }
        Ok(Self::public(&record))
    }

    async fn status(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request_id: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let record = self
            .store
            .lock()
            .await
            .status(&request_id, (self.clock)())?;
        Ok(Self::public(&record))
    }

    /// Cancels an operation that has not started.
    async fn cancel(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request_id: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let record = self
            .store
            .lock()
            .await
            .cancel(&request_id, (self.clock)())?;
        Ok(Self::public(&record))
    }

    async fn ssh(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::ssh::request(&request))
            .await
            .map_err(|_| Error::Refused("internal: SSH unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    /// Which agent programs an administrator may use.
    async fn agent_rooms(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::rooms::request(&request))
            .await
            .map_err(|_| Error::Refused("internal: agent programs unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    async fn mounts(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (state, _) = self.backup_parts()?;
        tokio::task::spawn_blocking(move || crate::storage::mounts::request(&state, &request))
            .await
            .map_err(|_| Error::Refused("internal: mounts unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    async fn publish_seed(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::vms::media::publish_seed(&name, &bytes))
            .await
            .map_err(|_| Error::Refused("internal: seed unavailable".into()))??;
        Ok("{}".into())
    }

    async fn hardware(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;

        tokio::task::spawn_blocking(move || crate::hardware::request(&request))
            .await
            .map_err(|_| Error::Refused("internal: hardware unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    /// Backup keys never enter the operation store.
    async fn cloud_backup(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (_, apps) = self.backup_parts()?;
        let vms = self.vms.clone();
        let vms = vms.ok_or_else(|| Error::Refused("unavailable: no storage here".into()))?;
        tokio::task::spawn_blocking(move || crate::cloud::request(apps, vms, &request))
            .await
            .map_err(|_| Error::Refused("internal: backup unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    /// Backup keys never enter the operation store.
    async fn app_backup(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (_, apps) = self.backup_parts()?;
        tokio::task::spawn_blocking(move || crate::apps::backup::request(apps, &request))
            .await
            .map_err(|_| Error::Refused("internal: backup unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    /// Fixed replication protocol, separate from generic plan replay.
    async fn replication(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        scope: String,
        identity: String,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || {
            crate::replication::request(&scope, &identity, &request)
        })
        .await
        .map_err(|_| Error::Refused("internal: replication unavailable".into()))?
        .map(|v| v.to_string())
        .map_err(|e| Error::Refused(format!("request-invalid: {e}")))
    }

    /// Interactive requests must never enter the replayable operation queue.
    async fn automation(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        actor: String,
        session: String,
        request: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::automation::request(&actor, &session, &request))
            .await
            .map_err(|_| Error::Refused("internal: automation unavailable".into()))?
            .map(|v| v.to_string())
            .map_err(|e| e.to_string())
            .map_err(|e| {
                Error::Refused(if e.starts_with("custom-app: ") {
                    e
                } else {
                    format!("request-invalid: {e}")
                })
            })
    }

    /// Answers a read-only query, such as `disks`, with JSON. Queries change
    /// nothing and need no plan.
    async fn query(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
        params: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        if name == "smart-pool-status" {
            if self.smart_mount.is_none() {
                return Ok(json!({"supported":false,"pools":[]}).to_string());
            }
            let mut status = self.smart_status().await?;
            crate::storage::smart_pools::pool_check::show_progress(&mut status);
            crate::storage::smart_pools::refresh_growth(&mut status);
            crate::storage::smart_pools::backend::rewrite::show(&mut status);
            return Ok(status.to_string());
        }
        let params: Value = serde_json::from_str(&params)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let unlocks = (name == "smart-pool-unlock").then(|| params["pool"].clone());
        let answer = self.answer(&name, params).await?;
        if let Some(pool) = unlocks.as_ref().and_then(Value::as_str)
            && let Some((_, known)) = &mut *self.smart_status.lock().await
        {
            crate::storage::smart_pools::backend::unlocked(known, pool);
        }
        Ok(answer.to_string())
    }

    /// Creates or updates the share login of a server account and sets its share password. Not an
    /// operation: the password must never be stored in an operation record.
    async fn set_share_user(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
        password: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .unwrap_or_else(crate::storage::state::StateFiles::system);
        tokio::task::spawn_blocking(move || {
            crate::storage::shares::set_user(&state, &name, &password)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Sets the server's time zone (an IANA name from the `time-zone` query).
    async fn set_time_zone(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        zone: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::timezone::set(&zone))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Adds a VPN peer. Without a public key a key pair is made and the
    /// reply's configuration carries its private key, which is never kept.
    /// A direct call so that key stays out of operation records.
    async fn vpn_add_peer(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
        public_key: String,
        device: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let out = tokio::task::spawn_blocking(move || {
            crate::vpn::add_peer(
                &name,
                &public_key,
                (!device.is_empty()).then_some(device.as_str()),
            )
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(out.to_string())
    }

    async fn vpn_forget_device(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        device: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let out = tokio::task::spawn_blocking(move || crate::vpn::forget_device(&device))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(out.to_string())
    }

    /// Renames the server. The API makes new certificates and tells paired devices.
    async fn set_hostname(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::network::set_hostname(&name))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Keeps (`keep`) or undoes the network change waiting for the dashboard. A direct call: it
    /// must not queue behind other operations while the countdown runs.
    async fn network_confirm(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        keep: bool,
        id: &str,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let out = crate::network::decide(id, keep).await?;
        Ok(out.to_string())
    }

    /// The root service's part of a configuration backup. It holds secrets,
    /// so it is a direct call the API encrypts at once, never an operation.
    async fn export_config(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (storage, apps) = self.backup_parts()?;
        let bundle = tokio::task::spawn_blocking(move || {
            crate::config_backup::export(&storage, &apps, &crate::ups::Store::system())
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(bundle.to_string())
    }

    /// Restores the root service's part of a configuration backup on a server that isn't set up:
    /// `code` is the console's setup code, `approve` the pools last used by another system that
    /// may be imported. The first phase only; see `restore_finish`.
    async fn restore_config(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        bundle: String,
        code: String,
        approve: Vec<String>,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (storage, apps) = self.backup_parts()?;
        let bundle: Value = serde_json::from_str(&bundle)
            .map_err(|e| Error::Refused(format!("backup-invalid: {e}")))?;
        let report = tokio::task::spawn_blocking(move || {
            let mut report = crate::config_backup::restore(
                &storage,
                &apps,
                &crate::ups::Store::system(),
                &bundle,
                &code,
                &approve,
            )?;
            report["id"] = Value::String(crate::config_backup::bundle_id(&bundle));
            Ok::<_, crate::operation::Refusal>(report)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(report.to_string())
    }

    /// Whether a first setup may go ahead: not over an unfinished restore.
    async fn begin_setup(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(crate::config_backup::begin_setup)
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Discards an unfinished restore, with the console's setup code.
    async fn abandon_restore(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        code: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let (storage, _) = self.backup_parts()?;
        tokio::task::spawn_blocking(move || crate::config_backup::abandon_restore(&storage, &code))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Ends setup for good. Only narrows what anyone may do.
    async fn close_setup(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(crate::config_backup::close_setup)
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// The restore's second phase, once the API holds the accounts: shares
    /// go on the network and apps install again.
    async fn restore_finish(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        id: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let (storage, apps) = self.backup_parts()?;
        let out =
            tokio::task::spawn_blocking(move || crate::config_backup::finish(&storage, &apps, &id))
                .await
                .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(out.to_string())
    }

    async fn factory_reset(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        hostname: String,
        apply: bool,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let guard = self.store.clone().lock_owned().await;
        if guard.busy() {
            return Err(Error::Refused(
                "server-busy: wait for running operations".into(),
            ));
        }
        let mount = self.smart_mount.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            crate::update::reset::request(&hostname, apply, mount)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(result.to_string())
    }

    async fn test_ups(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(crate::ups::test_battery)
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(serde_json::json!({"accepted":true}).to_string())
    }

    /// Changes the UPS settings. Not an operation: a network UPS's password
    /// must never be stored in an operation record.
    async fn configure_ups(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        params: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let params: Value = serde_json::from_str(&params)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let view = tokio::task::spawn_blocking(move || {
            crate::ups::configure(&crate::ups::Store::system(), &params)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(view.to_string())
    }

    /// Binds the system partition's TPM key to this start, unlocking with the
    /// recovery key. Not an operation: the key must never be stored.
    async fn bind_tpm(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        recovery_key: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        tokio::task::spawn_blocking(move || crate::boot::bind_tpm(&recovery_key))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Checks or replaces the system disk's recovery key. Not an operation:
    /// the key must never be stored.
    async fn recovery_key(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        action: String,
        params: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let params: Value = serde_json::from_str(&params)
            .map_err(|_| Error::Refused("request-invalid: recovery key".into()))?;
        let result =
            tokio::task::spawn_blocking(move || crate::recovery_key::act(&action, &params))
                .await
                .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(result.to_string())
    }

    /// Unlocks encrypted disks with the user's passphrase: `unraid` (a connected Unraid array,
    /// read-only or read-write) or `pool:NAME` (an adopted array after a start). Not an
    /// operation: the passphrase must never be stored.
    async fn unlock_disks(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        target: String,
        passphrase: String,
        writable: bool,
    ) -> Result<String, Error> {
        let passphrase = zeroize::Zeroizing::new(passphrase);
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .ok_or_else(|| Error::Refused("unavailable: storage is not managed here".into()))?;
        let answer = tokio::task::spawn_blocking(move || match target.strip_prefix("pool:") {
            Some(pool) => crate::storage::array::unlock(&state, pool, &passphrase).inspect(|_| {
                crate::storage::unraid::open_others(&state, pool, &passphrase);
            }),
            None if target.starts_with("dataset:") => crate::storage::zfs_keys::unlock(
                &state,
                target.trim_start_matches("dataset:"),
                &passphrase,
            ),
            None if target == "unraid" || target.starts_with("unraid:") => {
                let _change = crate::apps::backup::CHANGE.blocking_lock();
                let login = target
                    .strip_prefix("unraid:")
                    .and_then(|s| s.split_once(':'));
                crate::storage::unraid::unlock_candidate(&state, &passphrase, writable, login)
            }
            None => Err(crate::operation::Refusal(
                "request-invalid",
                format!("nothing to unlock named {target}"),
            )),
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(answer.to_string())
    }

    /// Locks a connected Unraid array's encrypted disks again.
    async fn lock_disks(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        target: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .ok_or_else(|| Error::Refused("unavailable: storage is not managed here".into()))?;
        if target != "unraid" {
            return Err(Error::Refused(format!(
                "request-invalid: nothing to lock named {target}"
            )));
        }
        tokio::task::spawn_blocking(move || {
            let _change = crate::apps::backup::CHANGE.blocking_lock();
            crate::storage::unraid::lock_candidate(&state)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// The API sends enabled share identities only. Names alone cannot
    /// authorize publication after a refresh or an account database rollback.
    async fn refresh_smart_shares(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        accounts: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let Some(mount) = self.smart_mount.clone() else {
            return Ok(());
        };
        let enabled = serde_json::from_str(&accounts)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        tokio::task::spawn_blocking(move || {
            crate::storage::smart_pools::readiness::refresh_shares(mount, &enabled)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// Record the UID retirement before SQLite can release its login name.
    async fn revoke_smart_account(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        uid: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let account = uid.clone();
        tokio::task::spawn_blocking(move || crate::ssh::forget(&account))
            .await
            .map_err(|_| Error::Refused("internal: SSH unavailable".into()))?
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let account = uid.clone();
        tokio::task::spawn_blocking(move || crate::rooms::forget(&account))
            .await
            .map_err(|_| Error::Refused("internal: agent programs unavailable".into()))?
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let Some(mount) = self.smart_mount.clone() else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || {
            crate::storage::smart_pools::readiness::revoke_account(mount, &uid)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    async fn remove_share_user(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<(), Error> {
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .ok_or_else(|| Error::Refused("unavailable: storage is not managed here".into()))?;
        tokio::task::spawn_blocking(move || crate::storage::shares::remove_user(&state, &name))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(())
    }

    /// A file browser action for `account` in the shares it may open (see
    /// `files::handle`). The API names the signed-in account.
    async fn files(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        account: String,
        action: String,
        params: String,
    ) -> Result<String, Error> {
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .ok_or_else(|| Error::Refused("unavailable: storage is not managed here".into()))?;
        let params: Value = serde_json::from_str(&params)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let answer = tokio::task::spawn_blocking(move || {
            crate::files::handle(&state, &account, &action, &params)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok(answer.to_string())
    }

    /// Opens a file for `account` to read, or a new upload to write, and
    /// hands over the descriptor with its details as JSON.
    async fn open_file(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        account: String,
        mode: String,
        params: String,
    ) -> Result<(zbus::OwnedFd, String), Error> {
        self.check_caller(&header, connection).await?;
        let state = self
            .storage
            .clone()
            .ok_or_else(|| Error::Refused("unavailable: storage is not managed here".into()))?;
        let params: Value = serde_json::from_str(&params)
            .map_err(|e| Error::Refused(format!("request-invalid: {e}")))?;
        let (fd, details) = tokio::task::spawn_blocking(move || {
            if account.is_empty() && mode == "model" {
                return crate::apps::models::open(&state, &params);
            }
            crate::files::open(&state, &account, &mode, &params)
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        Ok((zbus::OwnedFd::from(fd), details.to_string()))
    }

    #[zbus(signal)]
    async fn changed(
        emitter: &SignalEmitter<'_>,
        request_id: &str,
        state: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn closing(emitter: &SignalEmitter<'_>, path: &str) -> zbus::Result<()>;
}

/// Client side, used by the API and the admin CLI.
#[zbus::proxy(
    interface = "dev.enzim.ServerSystem1",
    default_service = "dev.enzim.ServerSystem1",
    default_path = "/dev/enzim/ServerSystem1"
)]
pub trait ServerSystem {
    fn get_capabilities(&self) -> zbus::Result<String>;
    fn plan(
        &self,
        request_id: &str,
        operation: &str,
        params: &str,
        actor: &str,
    ) -> zbus::Result<String>;
    fn submit(&self, request_id: &str, plan_sha256: &str) -> zbus::Result<String>;
    fn status(&self, request_id: &str) -> zbus::Result<String>;
    fn cancel(&self, request_id: &str) -> zbus::Result<String>;
    fn ssh(&self, request: &str) -> zbus::Result<String>;
    fn mounts(&self, request: &str) -> zbus::Result<String>;
    fn publish_seed(&self, name: &str, bytes: &[u8]) -> zbus::Result<String>;
    fn hardware(&self, request: &str) -> zbus::Result<String>;
    fn cloud_backup(&self, request: &str) -> zbus::Result<String>;
    fn app_backup(&self, request: &str) -> zbus::Result<String>;
    fn replication(&self, scope: &str, identity: &str, request: &str) -> zbus::Result<String>;
    fn automation(&self, actor: &str, session: &str, request: &str) -> zbus::Result<String>;
    fn query(&self, name: &str, params: &str) -> zbus::Result<String>;
    fn set_share_user(&self, name: &str, password: &str) -> zbus::Result<()>;
    fn refresh_smart_shares(&self, accounts: &str) -> zbus::Result<()>;
    fn revoke_smart_account(&self, uid: &str) -> zbus::Result<()>;
    fn remove_share_user(&self, name: &str) -> zbus::Result<()>;
    fn set_time_zone(&self, zone: &str) -> zbus::Result<()>;
    fn factory_reset(&self, hostname: &str, apply: bool) -> zbus::Result<String>;
    fn test_ups(&self) -> zbus::Result<String>;
    fn configure_ups(&self, params: &str) -> zbus::Result<String>;
    fn export_config(&self) -> zbus::Result<String>;
    fn restore_config(&self, bundle: &str, code: &str, approve: &[&str]) -> zbus::Result<String>;
    fn restore_finish(&self, id: &str) -> zbus::Result<String>;
    fn close_setup(&self) -> zbus::Result<()>;
    fn begin_setup(&self) -> zbus::Result<()>;
    fn abandon_restore(&self, code: &str) -> zbus::Result<()>;
    fn network_confirm(&self, keep: bool, id: &str) -> zbus::Result<String>;
    fn set_hostname(&self, name: &str) -> zbus::Result<()>;
    fn vpn_add_peer(&self, name: &str, public_key: &str, device: &str) -> zbus::Result<String>;
    fn vpn_forget_device(&self, device: &str) -> zbus::Result<String>;
    fn bind_tpm(&self, recovery_key: &str) -> zbus::Result<()>;
    fn recovery_key(&self, action: &str, params: &str) -> zbus::Result<String>;
    fn unlock_disks(&self, target: &str, passphrase: &str, writable: bool) -> zbus::Result<String>;
    fn lock_disks(&self, target: &str) -> zbus::Result<()>;
    fn files(&self, account: &str, action: &str, params: &str) -> zbus::Result<String>;
    fn open_file(
        &self,
        account: &str,
        mode: &str,
        params: &str,
    ) -> zbus::Result<(zbus::OwnedFd, String)>;
    #[zbus(signal)]
    fn changed(&self, request_id: String, state: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn closing(&self, path: String) -> zbus::Result<()>;
}
