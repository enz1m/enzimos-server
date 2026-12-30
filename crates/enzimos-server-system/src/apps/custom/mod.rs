//! Separate from catalogue operations. Review tickets and root challenges
//! live only in this process. Only installed revisions survive a restart.
mod back;
mod kept;
mod lan;
mod registry;
mod runtime;
mod size;
mod status;
mod storage;
use crate::automation::{
    authority::{DIR, Guard},
    scripts,
};
use crate::operation::Refusal;
use crate::storage::state::StateFiles;
pub(crate) use back::{Back, bring, keep, saved_name, there, uses};
use enzimos_server_apps::custom::{self, Image, Stack, digest};
pub(crate) use kept::{datasets, is_id};
use runtime::engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use size::watch as watch_sizes;
use status::refusal;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
pub(super) use storage::RestoreSpace;

type Result<T> = std::result::Result<T, String>;
type Work = MutexGuard<'static, ()>;
type Secrets = BTreeMap<String, BTreeMap<String, String>>;
static REVIEW: LazyLock<Mutex<BTreeMap<String, Review>>> = LazyLock::new(Default::default);
static WORK: Mutex<()> = Mutex::new(());
static NETWORK: Mutex<()> = Mutex::new(());
const RECORD: &str = "custom-apps.json";
pub(super) fn image_digest(image: &str) -> Result<String> {
    registry::resolve(image).map(|i| i.index)
}
fn nonce() -> Result<String> {
    scripts::id().map_err(|_| "Cannot generate review ID".into())
}
fn lock() -> Result<Guard> {
    Guard::open().map_err(|_| "Trusted state unavailable".into())
}
pub(crate) fn network_guard() -> std::result::Result<MutexGuard<'static, ()>, Refusal> {
    NETWORK
        .lock()
        .map_err(|_| Refusal("app-storage", "LAN reservations unavailable".into()))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    #[serde(skip)]
    restore_limit: Option<u64>,
    policy: u16,
    id: String,
    previous: String,
    stack: Stack,
    images: BTreeMap<String, Image>,
    users: BTreeMap<String, u32>,
    storage: storage::Storage,
    parent: Option<lan::Parent>,
    secret_versions: Secrets,
    #[serde(default)]
    confirmed_reuse: std::collections::BTreeSet<String>,
    /// The identity of the kept data this app starts with. Left out when
    /// empty: the digest of a plan is the app's revision.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    kept: String,
    /// Services that run as root get `ROOT_CAPABILITIES`. Apps reviewed before
    /// that was offered run without them until their next review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    root_capabilities: bool,
}
impl Plan {
    /// Whether this service may give its own data folders to other users.
    fn sets_owners(&self, key: &str) -> bool {
        let service = &self.stack.services[key];
        self.root_capabilities && service.root_user && !service.privileged
    }

    /// The pools the app needs: its own, those of its folders and Docker's.
    fn pools(&self) -> std::collections::BTreeSet<String> {
        let docker = super::Apps::docker_root();
        self.storage
            .paths
            .values()
            .flatten()
            .chain(&docker)
            .filter_map(|path| crate::resume::pool_of(path).map(str::to_owned))
            .chain([self.stack.pool.clone()])
            .collect()
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Retained {
    plan: Plan,
    secrets: Secrets,
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    prior: Option<Retained>,
    #[serde(default)]
    prior_mounts: BTreeMap<String, std::collections::BTreeSet<String>>,
    #[serde(default)]
    cleanup_pending: bool,
    #[serde(default)]
    prepared: bool,
    plan: Plan,
    revision: String,
    secrets: Secrets,
    epoch: String,
    desired: bool,
    status: String,
    storage_id: String,
    network_id: Option<String>,
    containers: BTreeMap<String, (String, String)>,
    in_flight: Option<String>,
    snapshot: Option<String>,
    #[serde(default)]
    before_restore: Option<(String, i64)>,
    #[serde(default)]
    snapshots: std::collections::BTreeSet<String>,
    attempts: u8,
    /// A pool it needs was closed. It starts once the pool is open, also
    /// after it gave up, but not after someone stopped it.
    #[serde(default)]
    waits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_logs: Option<String>,
    /// Images of earlier versions, by ID, to remove once this one runs.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    replaced: std::collections::BTreeSet<String>,
}
impl Record {
    /// The images of this version and of the one it can go back to.
    fn images(&self) -> impl Iterator<Item = &String> {
        let plans = std::iter::once(&self.plan).chain(self.prior.as_ref().map(|p| &p.plan));
        plans.flat_map(|plan| plan.images.values().map(|image| &image.config))
    }
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    apps: BTreeMap<String, Record>,
    // Never reassign an identity that may still own files or ACL entries.
    #[serde(default)]
    high_uid: u32,
    #[serde(default)]
    kept: BTreeMap<String, kept::Kept>,
}
pub struct Summary;

impl crate::query::Query for Summary {
    fn name(&self) -> &'static str {
        "custom-app-summary"
    }

    fn run(&self, _: &Value) -> std::result::Result<Value, Refusal> {
        let db = State::read().map_err(|e| Refusal("state-unreadable", e))?;
        let closed = crate::resume::closed(&StateFiles::system());
        let rows = db.apps.values().map(|r| {
            let away = pool_away(&r.plan, &closed);
            let state = if (r.desired || r.waits) && away {
                json!({"code":"paused"})
            } else {
                status::state(&r.status, r.cleanup_pending)
            };
            let running = state["code"] == "running" && !away;
            let ports: Vec<_> = r
                .plan
                .stack
                .services
                .values()
                .flat_map(|service| &service.ports)
                .filter(|p| p.protocol == "tcp" && !p.host_ip.is_loopback())
                .collect();
            let web = ports.first().map(|p| {
                json!({"hostIp": p.host_ip, "published": p.published, "target": p.target})
            });
            let published: Vec<_> = ports.iter().map(|p| p.published).collect();
            json!({"id": r.plan.id, "name": r.plan.stack.name, "running": running, "status": state["code"], "ports": published, "web": web})
        });
        Ok(Value::Array(rows.collect()))
    }
}

impl State {
    fn read() -> Result<Self> {
        match std::fs::read(Path::new(DIR).join(RECORD)) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| "App state damaged".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err("App state inaccessible".into()),
        }
    }
    fn save(&self, g: &Guard) -> Result<()> {
        g.write(RECORD, self)
            .map_err(|_| "Cannot persist app state".into())
    }
}
struct Review {
    created: Instant,
    actor: String,
    session: String,
    plan: Plan,
    secrets: Secrets,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    revision: String,
    stack: Option<Stack>,
    #[serde(default)]
    secrets: Secrets,
    #[serde(default)]
    ticket: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    challenge: String,
    #[serde(default)]
    delete_data: bool,
    #[serde(default)]
    previous_definition: bool,
    #[serde(default)]
    confirm_reuse: std::collections::BTreeSet<String>,
    #[serde(default)]
    read_only_system: BTreeMap<String, bool>,
    #[serde(default)]
    kept: String,
    /// The date the kept data to delete was shown with.
    #[serde(default)]
    removed: Option<i64>,
}

fn visible(p: &Plan) -> Value {
    let mut value = json!(p);
    for (name, s) in &p.stack.services {
        value["stack"]["services"][name]["environment"] =
            json!(s.environment.keys().collect::<Vec<_>>());
    }
    value["full"] = json!(p.stack.full());
    value
}
fn checked_record<'a>(db: &'a State, req: &Request) -> Result<&'a Record> {
    db.apps
        .get(&req.id)
        .filter(|r| r.revision == req.revision)
        .ok_or(refusal::REVISION_CHANGED.into())
}
fn compatible(old: &Stack, new: &Stack) -> Result<()> {
    if old.pool != new.pool
        || old.lan.as_ref().map(|l| l.address) != new.lan.as_ref().map(|l| l.address)
        || old.full() && !new.full()
    {
        return Err(refusal::NEW_APP.into());
    }
    Ok(())
}
fn check_ports(id: &str, stack: &Stack, db: &State) -> Result<()> {
    let ports = |s: &Stack| {
        s.services
            .values()
            .flat_map(|s| s.ports.iter().map(|p| p.published))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let requested = ports(stack);
    if requested.is_empty() {
        return Ok(());
    }
    let previous = db
        .apps
        .get(id)
        .map(|r| ports(&r.plan.stack))
        .unwrap_or_default();
    let live = super::taken_ports(&super::Apps::system(StateFiles::system()), "");
    for port in requested {
        if (live.contains(&port) && !previous.contains(&port))
            || db
                .apps
                .iter()
                .any(|(key, r)| key != id && ports(&r.plan.stack).contains(&port))
        {
            let (before, after) = refusal::PORT_TAKEN;
            return Err(format!("{before}{port}{after}"));
        }
    }
    Ok(())
}
fn review(req: Request, actor: &str, session: &str) -> Result<Value> {
    let db = State::read()?;
    let (plan, secrets) = propose(req, &db, None, false)?;
    let old = db.apps.get(&plan.id);
    let ticket = nonce()?;
    let result = json!({"ticket":ticket,"revision":digest(&plan),"plan":visible(&plan),"previous":old.map(|r|visible(&r.plan))});
    let mut pending = REVIEW.lock().map_err(|_| "Review unavailable")?;
    pending.retain(|_, r| r.created.elapsed().as_secs() < 600 && r.session != session);
    if pending.len() >= 32 {
        return Err("Too many pending reviews".into());
    }
    pending.insert(
        ticket,
        Review {
            plan,
            secrets,
            actor: actor.into(),
            session: session.into(),
            created: Instant::now(),
        },
    );
    Ok(result)
}

/// What setting up or changing an app would do, checked against the server as
/// it is now. An app from a backup prefers the images it ran with.
fn propose(
    req: Request,
    db: &State,
    images_then: Option<&BTreeMap<String, Image>>,
    replacing_data: bool,
) -> Result<(Plan, Secrets)> {
    let old = if req.id.is_empty() {
        None
    } else {
        Some(checked_record(db, &req)?)
    };
    let prior = if req.previous_definition {
        if req.stack.is_some() || !req.secrets.is_empty() {
            return Err("Review the previous definition separately".into());
        }
        Some(
            old.and_then(|r| r.prior.as_ref())
                .ok_or("No retained definition")?,
        )
    } else {
        None
    };
    let mut stack = req
        .stack
        .or_else(|| prior.map(|r| r.plan.stack.clone()))
        .or_else(|| old.map(|r| r.plan.stack.clone()))
        .ok_or("Provide an app")?;
    for (key, on) in &req.read_only_system {
        stack
            .services
            .get_mut(key)
            .ok_or("Unknown service")?
            .read_only_system = *on;
    }
    stack.validate()?;
    if let Some(record) = old {
        compatible(&record.plan.stack, &stack)?;
    }
    if images_then.is_none() && stack.full() && !lock()?.state.enabled() {
        return Err(refusal::ACCESS_OFF.into());
    }
    if old.is_some() && !req.kept.is_empty() {
        return Err(refusal::NEW_APP.into());
    }
    let id = match old {
        Some(r) => r.plan.id.clone(),
        None if !req.kept.is_empty() => req.kept.clone(),
        None => format!("c{}", &nonce()?[..20]),
    };
    let kept = if req.kept.is_empty() {
        String::new()
    } else if replacing_data {
        kept::replacement(db, &id, &stack)?.storage_id
    } else {
        kept::offer(db, &id, &stack)?.storage_id
    };
    check_ports(&id, &stack, db)?;
    let (storage, _) = storage::resolve(&id, &stack)?;
    let old_mounts = old
        .map(|r| storage::owned_data_mounts(&r.plan.stack))
        .unwrap_or_default();
    let reuses = storage::retained_reuses(Path::new(&storage.root), &stack, &old_mounts)?;
    let unconfirmed = reuses
        .iter()
        .filter(|f| kept.is_empty() && !req.confirm_reuse.contains(*f))
        .cloned()
        .collect::<Vec<_>>();
    if !unconfirmed.is_empty() {
        return Err(format!("{}{}", storage::RETAINED, unconfirmed.join(", ")));
    }
    let parent = stack
        .lan
        .as_ref()
        .map(|l| lan::resolve(l, db, &id))
        .transpose()?;
    if old.is_none()
        && let Some(lan) = &stack.lan
    {
        lan::probe(lan)?;
    }
    let users = storage::allocate(db, &id, &stack)?;
    let mut secrets = Secrets::new();
    let mut secret_versions = Secrets::new();
    let mut images = BTreeMap::new();
    for (key, s) in &stack.services {
        for name in &s.secrets {
            let entered = req.secrets.get(key).and_then(|r| r.get(name));
            let (value, version) = if let Some(value) = entered {
                (value.clone(), nonce()?)
            } else {
                let previous = old.ok_or(refusal::PASSWORDS)?;
                let (source, versions) = match prior {
                    Some(r) => (&r.secrets, &r.plan.secret_versions),
                    None => (&previous.secrets, &previous.plan.secret_versions),
                };
                let lookup = |m: &Secrets| {
                    m.get(key)
                        .and_then(|r| r.get(name))
                        .cloned()
                        .ok_or(refusal::PASSWORDS)
                };
                (lookup(source)?, lookup(versions)?)
            };
            if value.len() > 4096 || value.contains('\0') {
                return Err(refusal::PASSWORD_LONG.into());
            }
            secrets
                .entry(key.clone())
                .or_default()
                .insert(name.clone(), value);
            secret_versions
                .entry(key.clone())
                .or_default()
                .insert(name.clone(), version);
        }
        let image = if let Some(retained) = prior {
            retained
                .plan
                .images
                .get(key)
                .ok_or("Missing pinned image")?
                .clone()
        } else {
            let then = images_then.and_then(|images| back::image(&s.image, images.get(key)?));
            match then {
                Some(image) => image,
                None => registry::resolve(&s.image).map_err(|e| format!("{key}: {e}"))?,
            }
        };
        s.check_folders(key, &image)?;
        images.insert(key.clone(), image);
    }
    let root_capabilities = stack
        .services
        .values()
        .any(|s| s.root_user && !s.privileged);
    let plan = Plan {
        restore_limit: None,
        policy: 1,
        id,
        previous: req.revision,
        stack,
        images,
        users,
        storage,
        parent,
        secret_versions,
        confirmed_reuse: reuses,
        kept,
        root_capabilities,
    };
    Ok((plan, secrets))
}
fn validate(p: &Plan, db: &State) -> Result<Vec<std::fs::File>> {
    if p.policy != 1 || !custom::name(&p.id) {
        return Err("Review the current app policy".into());
    }
    p.stack.validate()?;
    let (storage, pins) = storage::resolve(&p.id, &p.stack)?;
    if storage != p.storage
        || p.stack
            .lan
            .as_ref()
            .map(|l| lan::resolve(l, db, &p.id))
            .transpose()?
            != p.parent
    {
        return Err(refusal::PLACE_CHANGED.into());
    }
    Ok(pins)
}

/// The supervisor holds the lock while it watches a service start.
fn change_guard() -> Result<Work> {
    for _ in 0..40 {
        if let Ok(guard) = WORK.try_lock() {
            return Ok(guard);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(refusal::BUSY.into())
}

fn apply(req: Request, actor: &str, session: &str) -> Result<Value> {
    let _work = change_guard()?;
    let mut tickets = REVIEW.lock().map_err(|_| "Review unavailable")?;
    let item = tickets
        .get(&req.ticket)
        .filter(|r| {
            r.actor == actor
                && r.session == session
                && r.created.elapsed().as_secs() < 600
                && digest(&r.plan) == req.revision
        })
        .ok_or(refusal::REVIEW_EXPIRED)?;
    let mut db = State::read()?;
    let plan = &item.plan;
    refuse_restore(&plan.id)?;
    let old = db.apps.get(&plan.id);
    if old.map_or("", |r| &r.revision) != plan.previous
        || storage::allocate(&db, &plan.id, &plan.stack)? != plan.users
    {
        return Err(refusal::STATE_CHANGED.into());
    }
    check_ports(&plan.id, &plan.stack, &db)?;
    let old_mounts = old
        .map(|r| storage::owned_data_mounts(&r.plan.stack))
        .unwrap_or_default();
    let live_reuses =
        storage::retained_reuses(Path::new(&plan.storage.root), &plan.stack, &old_mounts)?;
    let missing_reuse = live_reuses
        .iter()
        .filter(|f| !plan.confirmed_reuse.contains(*f))
        .cloned()
        .collect::<Vec<_>>();
    if !missing_reuse.is_empty() {
        return Err(format!("{}{}", storage::RETAINED, missing_reuse.join(", ")));
    }
    let _pins = validate(plan, &db)?;
    let kept = if plan.kept.is_empty() {
        None
    } else {
        let kept = kept::offer(&db, &plan.id, &plan.stack)?;
        if kept.storage_id != plan.kept {
            return Err(refusal::KEPT_GONE.into());
        }
        Some(kept)
    };
    let mut guard = lock()?;
    if plan.stack.full()
        && let Some(challenge) = crate::automation::approve_app(
            &mut guard,
            actor,
            session,
            format!("{}:{}", req.ticket, req.revision),
            &req.challenge,
            &req.code,
        )
        .map_err(|e| e.to_string())?
    {
        return Ok(json!({"challenge":challenge}));
    }
    let epoch = guard.state.epoch().to_string();
    let review = tickets.remove(&req.ticket).ok_or("Review consumed")?;
    drop(tickets);
    guard
        .audit(actor, "custom-apply", &req.revision, "approved")
        .map_err(|_| "Cannot audit installation")?;
    drop(guard);
    let id = put(
        &mut db,
        review.plan,
        review.secrets,
        kept,
        epoch,
        true,
        None,
    )?;
    drop(_work);
    std::thread::spawn(supervise);
    Ok(json!({"id":id}))
}

/// Puts a checked plan in place of what the app was before. With `desired` it
/// starts next, otherwise it stays stopped until somebody approves it.
fn put(
    db: &mut State,
    plan: Plan,
    secrets: Secrets,
    kept: Option<kept::Kept>,
    epoch: String,
    desired: bool,
    restored: Option<String>,
) -> Result<String> {
    let id = plan.id.clone();
    let mut snapshot = None;
    if let Some(previous) = db.apps.get_mut(&id) {
        if !previous.storage_id.is_empty() {
            let name = storage::snapshot_name()?;
            previous.snapshots.insert(name.clone());
            snapshot = Some(name);
        }
        previous.desired = false;
        previous.cleanup_pending = true;
        previous.status = "Stopping for replacement".into();
        runtime::persist(&lock()?, previous)?;
        runtime::stop(&db.apps[&id])?;
    }
    let old = db.apps.get(&id);
    let mut storage_id = old.map(|r| r.storage_id.clone()).unwrap_or_default();
    let mut snapshots = old.map(|r| r.snapshots.clone()).unwrap_or_default();
    if let (Some(old), Some(name)) = (old, &snapshot) {
        storage::verify(&old.plan, &old.storage_id)?;
        storage::snapshot(&old.plan.stack.pool, &old.plan.storage, name)?;
    }
    if let Some(kept) = kept {
        let (kept, name) = match &restored {
            Some(name) => (kept, name.clone()),
            None => kept::snapshot(&id, kept)?,
        };
        snapshots = kept.snapshots;
        snapshots.insert(name.clone());
        snapshot = Some(name);
        storage_id = kept.storage_id;
    }
    let prior_mounts = old
        .map(|r| storage::owned_data_mounts(&r.plan.stack))
        .unwrap_or_default();
    let replaced = old
        .into_iter()
        .flat_map(|r| r.images().chain(&r.replaced).cloned())
        .collect();
    let mut record = Record {
        prepared: false,
        cleanup_pending: false,
        prior_mounts,
        prior: old
            .filter(|r| r.plan.stack.full() == plan.stack.full())
            .map(|r| Retained {
                plan: r.plan.clone(),
                secrets: r.secrets.clone(),
            }),
        revision: digest(&plan),
        plan,
        secrets,
        epoch,
        desired,
        status: if desired { "preparing" } else { "stopped" }.into(),
        storage_id,
        network_id: old.and_then(|r| r.network_id.clone()),
        containers: BTreeMap::new(),
        in_flight: None,
        before_restore: restored
            .as_ref()
            .map(|name| (name.clone(), crate::storage::now()))
            .or_else(|| old.and_then(|r| r.before_restore.clone())),
        snapshot,
        snapshots,
        attempts: 0,
        waits: false,
        last_logs: None,
        replaced,
    };
    {
        let _network = network_guard().map_err(|e| e.1)?;
        validate(&record.plan, db)?;
        if !desired {
            if restored.is_some() {
                storage::Held::of(&record).verify()?;
                let root = Path::new(&record.plan.storage.root);
                storage::prepare_folders(root, &record.plan, &record.prior_mounts)?;
                rustix::fs::syncfs(std::fs::File::open(root).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            } else {
                storage::prepare(&record.plan, &record.storage_id, &record.prior_mounts)?;
            }
            record.prepared = true;
        }
        let g = lock()?;
        if desired {
            runtime::admit(&g, &record)?;
        }
        let mut db = State::read()?;
        db.high_uid = db.high_uid.max(
            record
                .plan
                .users
                .values()
                .copied()
                .max()
                .unwrap_or_default(),
        );
        db.kept.remove(&id);
        db.apps.insert(id.clone(), record);
        db.save(&g)?;
    }
    Ok(id)
}
pub fn request(actor: &str, session: &str, raw: &str) -> Result<Value> {
    answer(actor, session, raw).map_err(refusal)
}
fn answer(actor: &str, session: &str, raw: &str) -> Result<Value> {
    let req: Request = serde_json::from_str(raw).map_err(|_| "Invalid custom app fields")?;
    match req.action.as_str() {
        "custom-list" => {
            let db = State::read()?;
            let storage = StateFiles::system()
                .workloads_checked()
                .map_err(|_| "Storage unavailable")?;
            let closed = crate::resume::closed(&StateFiles::system());
            let destroyed = crate::storage::smart_pools::workloads::destroyed_homes(
                db.apps.values().map(|r| r.plan.stack.pool.as_str()),
            );
            let apps: Vec<_> = db.apps.values().map(|r| {
                let state = if (r.desired || r.waits) && pool_away(&r.plan, &closed) {
                    json!({"code":"paused"})
                } else {
                    status::state(&r.status, r.cleanup_pending)
                };
                let point = r.before_restore.as_ref().map(|(name, at)| {
                    let home = &r.plan.stack.pool;
                    let path = match storage.pools.iter().find(|p| &p.name == home).map(|p| p.kind) {
                        Some(enzimos_server_protocol::PoolKind::Zfs) => format!("{}/.zfs/snapshot/{name}",r.plan.storage.root),
                        Some(enzimos_server_protocol::PoolKind::Btrfs) => format!("{}/{home}/.snapshots/{name}",crate::storage::POOL_ROOT),
                        _ => name.clone(),
                    };
                    json!({"path":path,"at":at})
                });
                json!({"id":r.plan.id,"revision":r.revision,"plan":visible(&r.plan),"state":state,"desired":r.desired,"poolDestroyed":destroyed.contains_key(&r.plan.stack.pool),"deletedPool":destroyed.get(&r.plan.stack.pool).filter(|name| !name.is_empty()),"snapshot":r.snapshot,"beforeRestore":point,"previousDefinition":r.prior.is_some(),"log":r.last_logs.as_deref().map(runtime::last_lines)})
            }).collect();
            Ok(
                json!({"apps":apps,"kept":kept::count(&db),"enabled":lock()?.state.enabled(),"pools":storage.pools.iter().filter(|p|p.kind!=enzimos_server_protocol::PoolKind::Array).map(|p|&p.name).collect::<Vec<_>>(),"shares":storage.shares.iter().map(|s|&s.name).collect::<Vec<_>>() }),
            )
        }
        "custom-review" => review(req, actor, session),
        "custom-apply" => apply(req, actor, session),
        "custom-kept" => kept::list(),
        "custom-kept-delete" => {
            recover_before_removal(&req.id)?;
            kept::delete(&change_guard()?, &req.id, req.removed)?;
            lock()?
                .audit(actor, &req.action, &req.id, "complete")
                .map_err(|_| "Audit unavailable")?;
            Ok(json!({}))
        }
        "custom-stop" | "custom-remove" => {
            let id = &req.id;
            if req.action == "custom-remove" {
                recover_before_removal(id)?;
            }
            let delete = req.action == "custom-remove" && req.delete_data;
            if delete && super::backup::running(&format!("custom:{id}")) {
                return Err(status::refusal::DATA_BACKUP.into());
            }
            let _work = change_guard()?;
            let mut db = State::read()?;
            refuse_restore(id)?;
            let current = checked_record(&db, &req)?;
            let pool = &current.plan.stack.pool;
            let removing = req.action == "custom-remove";
            let local = removing && crate::storage::smart_pools::workloads::destroyed_home(pool);
            let _change = local
                .then(|| {
                    super::backup::CHANGE
                        .try_lock()
                        .map_err(|_| "App change in progress")
                })
                .transpose()?;
            let no_engine = local && super::no_docker_after_destroy().map_err(|e| e.1)?;
            if delete && !local {
                // Nothing stops when the data has to stay.
                runtime::check_delete(current, &db)?;
            }
            let stopping = db.apps.get_mut(id).unwrap();
            stopping.desired = false;
            stopping.attempts = 0;
            stopping.waits = false;
            stopping.status = "Stopping".into();
            stopping.cleanup_pending = true;
            runtime::persist(&lock()?, &db.apps[id])?;
            let old = &db.apps[id];
            if !no_engine {
                runtime::stop(old)?;
                if removing {
                    runtime::remove(old, &db, delete && !local)?;
                }
            }
            let g = lock()?;
            let mut db = State::read()?;
            checked_record(&db, &req)?;
            if removing {
                if let Some(removed) = db.apps.remove(id)
                    && !local
                    && !delete
                    && !removed.storage_id.is_empty()
                {
                    db.kept.insert(id.clone(), kept::Kept::of(&removed));
                }
            } else {
                let stopped = db.apps.get_mut(id).unwrap();
                stopped.status = "stopped".into();
                stopped.cleanup_pending = false;
                stopped.containers.clear();
                stopped.in_flight = None;
            }
            db.save(&g)?;
            if req.action == "custom-remove" {
                let apps = super::Apps::system(StateFiles::system());
                super::backup::forget(&apps, &format!("custom:{id}"));
            }
            g.audit(actor, &req.action, &req.revision, "complete")
                .map_err(|_| "Audit unavailable")?;
            Ok(json!({}))
        }
        _ => Err("Unknown custom app request".into()),
    }
}

// A failed cleanup delays retry. It never grants a restart to a stopped
// app, an ambiguous start, or a revision that exhausted its retry budget.
fn retry_allowed(desired: bool, in_flight: bool, attempts: u8) -> bool {
    desired && !in_flight && attempts < TRIES
}
const TRIES: u8 = 3;

/// Seconds to wait each time an image registry refuses more requests.
const REGISTRY_PAUSES: [u64; 5] = [15, 30, 60, 120, 240];

static REGISTRY_PAUSED: Mutex<BTreeMap<String, (usize, Instant)>> = Mutex::new(BTreeMap::new());

fn registry_paused(id: &str) -> bool {
    REGISTRY_PAUSED
        .lock()
        .is_ok_and(|p| p.get(id).is_some_and(|(_, until)| Instant::now() < *until))
}

/// Puts off the next try. False when the registry has asked too often.
fn pause_for_registry(id: &str) -> bool {
    let Ok(mut paused) = REGISTRY_PAUSED.lock() else {
        return false;
    };
    let times = paused.get(id).map_or(0, |(times, _)| *times);
    let Some(pause) = REGISTRY_PAUSES.get(times) else {
        paused.remove(id);
        return false;
    };
    let until = Instant::now() + Duration::from_secs(*pause);
    paused.insert(id.to_owned(), (times + 1, until));
    true
}

#[test]
fn cold_boot_retry_preserves_only_unambiguous_requests() {
    assert!(retry_allowed(true, false, 1));
    assert!(retry_allowed(true, false, 2));
    assert!(!retry_allowed(true, false, 3));
    assert!(!retry_allowed(false, false, 1));
    assert!(!retry_allowed(true, true, 1));
}

/// Whether an app waits for one of its pools. One whose state can't be read
/// counts as closed.
fn pool_away(plan: &Plan, closed: &std::collections::BTreeSet<String>) -> bool {
    let pools = plan.pools();
    let state = StateFiles::system().workloads_checked();
    !pools.is_disjoint(closed)
        || !state.is_ok_and(|s| {
            // A Smart pool's place for apps is only listed while it's open.
            (pools.iter())
                .filter(|p| crate::storage::smart_pools::workloads::is_alias(p))
                .all(|home| s.pools.iter().any(|p| p.name == *home))
        })
}

pub fn supervise() {
    let Ok(_work) = WORK.try_lock() else { return };
    if !crate::update::automation_ready() {
        return;
    }
    let Ok(db) = State::read() else { return };
    let apps = super::Apps::system(StateFiles::system());
    let closed = crate::resume::closed(&apps.storage);
    for id in db.apps.keys().cloned().collect::<Vec<_>>() {
        // Its earlier data goes back first.
        if super::backup::unsettled(&apps.state, &format!("custom:{id}")) {
            continue;
        }
        let mut r = db.apps[&id].clone();
        // An intentional storage pause is not a failed container launch.
        // Leave cleanup and approval state untouched until the verified mount returns.
        let away = pool_away(&r.plan, &closed);
        let gave_up = !r.desired && r.attempts >= TRIES;
        if away && !r.waits && (r.desired || gave_up) {
            r.waits = true;
            if let Ok(g) = lock() {
                let _ = runtime::persist(&g, &r);
            }
        } else if !away && r.waits && gave_up && !r.cleanup_pending {
            r.desired = true;
            r.attempts = 0;
            r.in_flight = None;
            r.containers.clear();
            if let Err(e) = wanted_again(&r) {
                tracing::warn!(%e, "an app whose pool opened");
                continue;
            }
        }
        if r.desired && !r.cleanup_pending && r.in_flight.is_none() && away {
            continue;
        }
        if r.cleanup_pending {
            // Docker can still be starting at the first boot reconciliation.
            // Never launch until removal is verified, even on a later pass.
            if runtime::stop(&r).is_err() {
                continue;
            }
            r.cleanup_pending = false;
            r.containers.clear();
            r.in_flight = None;
            if !r.desired && r.status != status::TOO_LARGE {
                r.status = "stopped".into();
            }
        } else if !r.desired {
            continue;
        }
        if r.desired && !away && !registry_paused(&id) {
            match runtime::reconcile(&mut r, &db) {
                Ok(up) => {
                    r.waits &= !up;
                    if up && r.last_logs.is_none() {
                        runtime::forget_replaced_images(&mut r, &db);
                    }
                    if let Ok(mut paused) = REGISTRY_PAUSED.lock() {
                        paused.remove(&id);
                    }
                }
                Err(e) if e == refusal::REGISTRY_WAITS && pause_for_registry(&id) => {
                    r.cleanup_pending = runtime::stop(&r).is_err();
                    r.status = e;
                }
                Err(e) => {
                    let e = if e == refusal::REGISTRY_WAITS {
                        refusal::DOWNLOAD.to_owned()
                    } else {
                        e
                    };
                    let captured = runtime::capture_logs(&r);
                    if !captured.trim().is_empty() {
                        r.last_logs = Some(captured);
                    }
                    let closed = crate::resume::closed(&apps.storage);
                    let interrupted = r.in_flight.is_some();
                    if !pool_away(&r.plan, &closed) {
                        r.attempts = r.attempts.saturating_add(1);
                        r.desired = retry_allowed(r.desired, interrupted, r.attempts);
                        if !r.desired {
                            r.attempts = TRIES;
                            if std::mem::take(&mut r.waits) {
                                let name = r.plan.stack.name.clone();
                                crate::resume::report(&apps.storage, vec![name]);
                            }
                        }
                        r.cleanup_pending = runtime::stop(&r).is_err();
                    } else {
                        r.desired = true;
                        r.waits = true;
                        r.cleanup_pending = runtime::stop(&r).is_err() || interrupted;
                    }
                    r.status = if r.cleanup_pending {
                        format!("Container cleanup pending · {e}")
                    } else {
                        e
                    };
                }
            }
        }
        if let Ok(g) = lock() {
            let _ = runtime::persist(&g, &r);
        }
    }
}
/// Saves that an app is to run again. The caller holds `WORK`, so nobody stopped it meanwhile.
fn wanted_again(r: &Record) -> Result<()> {
    let g = lock()?;
    let mut db = State::read()?;
    db.apps.insert(r.plan.id.clone(), r.clone());
    db.save(&g)
}

pub(crate) fn revoke(g: &Guard) -> std::io::Result<()> {
    let mut db = State::read().map_err(std::io::Error::other)?;
    let mut failed = false;
    for r in db.apps.values_mut().filter(|r| r.plan.stack.full()) {
        r.desired = false;
        r.attempts = 0;
        r.waits = false;
        r.status = "Full access revoked".into();
        r.cleanup_pending = runtime::stop(r).is_err();
        if r.cleanup_pending {
            r.status = "Revocation pending cleanup".into();
            failed = true;
        }
    }
    if !db.apps.is_empty() {
        db.save(g).map_err(std::io::Error::other)?;
    }
    if failed {
        return Err(std::io::Error::other("Verify root app shutdown"));
    }
    Ok(())
}
pub(crate) fn check_network_change(params: &Value) -> std::result::Result<(), Refusal> {
    let db = State::read().map_err(|e| Refusal("app-storage", e))?;
    let mut names = vec![];
    for r in db.apps.values() {
        if let Some(parent) = &r.plan.parent {
            let uses = |v: &Value| v == "enzimos-lan" || parent.members.iter().any(|n| v == n);
            if uses(&params["interface"])
                || uses(&params["parent"])
                || params["members"]
                    .as_array()
                    .is_some_and(|members| members.iter().any(uses))
            {
                names.push(r.plan.stack.name.clone());
            }
        }
    }
    if !names.is_empty() {
        return Err(Refusal(
            "network-in-use",
            format!("LAN apps: {}", names.join(", ")),
        ));
    }
    Ok(())
}

/// Serialize storage changes with custom installation and reconciliation.
/// Even a stopped app retains data and a reservation until removed.
pub(crate) fn storage_guard() -> std::result::Result<MutexGuard<'static, ()>, Refusal> {
    WORK.try_lock().map_err(|_| {
        Refusal(
            "app-storage",
            "An app change is in progress. Try again.".into(),
        )
    })
}

pub(crate) fn check_storage(
    pool: Option<&str>,
    share: Option<&str>,
) -> std::result::Result<(), Refusal> {
    let db = State::read().map_err(|e| Refusal("app-storage", e))?;
    let root = super::Apps::docker_root();
    let mut names = vec![];
    for record in db.apps.values() {
        let p = &record.plan;
        let uses_pool = pool.is_some_and(|name| {
            let path = Path::new(crate::storage::POOL_ROOT).join(name);
            p.stack.pool == name
                || root
                    .as_ref()
                    .is_some_and(|r| Path::new(r).starts_with(&path))
                || p.storage
                    .paths
                    .values()
                    .flatten()
                    .any(|source| Path::new(source).starts_with(&path))
        });
        let uses_share = share.is_some_and(|name| {
            p.stack
                .services
                .values()
                .flat_map(|s| &s.mounts)
                .any(|m| m.kind == custom::Kind::Share && m.source == name)
        });
        if uses_pool || uses_share {
            names.push(p.stack.name.clone());
        }
    }
    if !names.is_empty() {
        return Err(Refusal(
            "app-storage",
            format!(
                "Remove these custom app dependencies first: {}",
                names.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Validates and (when `create` is true) probes + ensures the `enzimos-lan` macvlan Docker
/// network for a catalogue app that declares `[network.macvlan]`. Fails closed if custom-apps
/// state cannot be read or if any other app reserves the same IPv4 address.
pub(crate) fn ensure_catalogue_lan(
    id: &str,
    service: &str,
    address: &str,
    other_catalogue_ips: &[String],
    create: bool,
) -> std::result::Result<(String, String), Refusal> {
    let ip: std::net::Ipv4Addr = address
        .trim()
        .parse()
        .map_err(|_| Refusal("request-invalid", "Invalid LAN IPv4 address".into()))?;
    let ip_str = ip.to_string();
    if other_catalogue_ips.iter().any(|other| other == &ip_str) {
        return Err(Refusal(
            "network-invalid",
            "Address already reserved by another app".into(),
        ));
    }
    let lan_cfg = custom::Lan {
        parent: "enzimos-lan".into(),
        service: service.to_owned(),
        address: ip,
        reserved: true,
        exposed: true,
    };
    let _net_guard = network_guard()?;
    let db = State::read().map_err(|e| Refusal("state-read-failed", e))?;
    let parent = lan::resolve(&lan_cfg, &db, id).map_err(|e| Refusal("network-invalid", e))?;
    if create {
        lan::probe(&lan_cfg).map_err(|e| Refusal("network-invalid", e))?;
        let existing = engine(&["network", "inspect", "-f", "{{.Id}}", &parent.name]).ok();
        let existing = existing.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let _ = lan::ensure(&parent, existing).map_err(|e| Refusal("network-invalid", e))?;
    }
    Ok((parent.name, ip_str))
}

pub(super) fn backup_items() -> Result<Vec<String>> {
    Ok(State::read()?
        .apps
        .keys()
        .map(|id| format!("custom:{id}"))
        .collect())
}

/// Where each custom app has its data, by its ID, and what is noted about the
/// data that removed ones left, by its dataset.
#[allow(clippy::type_complexity)]
pub(super) fn homes() -> Result<(BTreeMap<String, String>, BTreeMap<String, (String, Value)>)> {
    let db = State::read()?;
    let notes = kept::notes(&db);
    let apps = db.apps.into_iter();
    let homes = apps.map(|(id, r)| (id, r.plan.storage.dataset));
    Ok((homes.collect(), notes))
}

pub(super) fn service_names() -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    Ok(State::read()?
        .apps
        .into_iter()
        .map(|(id, r)| (id, r.plan.stack.services.into_keys().collect()))
        .collect())
}

pub(crate) struct Saved {
    pub id: String,
    pub name: String,
    pub pool: String,
    pub dataset: String,
    pub root: String,
    /// What it takes to set the app up again, secrets included.
    pub definition: Value,
}
/// The IDs of all images that the custom apps run or can go back to.
pub(super) fn images() -> Result<std::collections::BTreeSet<String>> {
    let db = State::read()?;
    Ok(db.apps.values().flat_map(Record::images).cloned().collect())
}

pub(crate) fn saved() -> Result<Vec<Saved>> {
    let apps = State::read()?.apps.into_iter();
    Ok(apps
        .filter(|(_, r)| r.prepared)
        .map(|(id, r)| Saved {
            id,
            name: r.plan.stack.name.clone(),
            pool: r.plan.stack.pool.clone(),
            dataset: r.plan.storage.dataset,
            root: r.plan.storage.root,
            definition: json!({"stack":r.plan.stack,"users":r.plan.users,"images":r.plan.images,"secrets":r.secrets}),
        })
        .collect())
}

pub(super) fn backup_pools() -> Result<std::collections::BTreeMap<String, String>> {
    Ok(State::read()?
        .apps
        .into_iter()
        .map(|(id, r)| (id, r.plan.stack.pool))
        .collect())
}
/// The pools with the data of removed apps, for as long as that data exists.
pub(super) fn kept_pools() -> Result<BTreeMap<String, String>> {
    Ok(State::read()?
        .kept
        .into_iter()
        .filter(|(_, kept)| !kept.lost())
        .map(|(id, kept)| (id, kept.pool))
        .collect())
}
pub(super) fn backup_names() -> Result<std::collections::BTreeMap<String, String>> {
    Ok(State::read()?
        .apps
        .into_iter()
        .map(|(id, r)| (id, r.plan.stack.name))
        .collect())
}
pub(super) fn kept_running() -> Result<Vec<String>> {
    Ok(State::read()?
        .apps
        .into_values()
        .filter(|r| r.desired)
        .map(|r| r.plan.stack.name)
        .collect())
}
pub(crate) fn stored_on(pool: &str) -> Result<Vec<String>> {
    Ok(State::read()?
        .apps
        .into_values()
        .filter(|r| r.plan.stack.pool == pool)
        .map(|r| r.plan.stack.name)
        .collect())
}

/// The apps that run and need one of these pools.
pub(crate) fn running_on(pools: &std::collections::BTreeSet<String>) -> Result<Vec<String>> {
    Ok(State::read()?
        .apps
        .into_values()
        .filter(|r| r.desired && !r.plan.pools().is_disjoint(pools))
        .map(|r| r.plan.stack.name)
        .collect())
}
/// An app has to be restored where its data is. One that has none left can be
/// recreated on any pool.
pub(super) fn confirm_pool(selected: &str, home: Option<&str>, recreate: bool) -> Result<()> {
    let Some(home) = home.or(recreate.then_some(selected)) else {
        return Err("Select an installed custom stack or its kept data".into());
    };
    if selected.is_empty() || selected != home {
        return Err("Choose the installed custom stack’s storage home or review a new stack on the selected home".into());
    }
    Ok(())
}

#[test]
fn restore_requires_the_installed_stack_home() {
    for recreate in [false, true] {
        assert!(confirm_pool("first", Some("first"), recreate).is_ok());
        assert!(confirm_pool("other", Some("first"), recreate).is_err());
        assert!(confirm_pool("", Some("first"), recreate).is_err());
        assert!(confirm_pool("", None, recreate).is_err());
        assert_eq!(confirm_pool("other", None, recreate).is_ok(), recreate);
    }
}

// Recreated apps stay stopped until local review, including Full Access approval.
pub(super) fn with_backup<T>(
    id: &str,
    restore: Option<(&Value, Option<&str>)>,
    pool: &str,
    fenced: &std::sync::atomic::AtomicBool,
    half_moved: &std::cell::Cell<bool>,
    work: impl FnOnce(
        Value,
        &Path,
        Option<RestoreSpace>,
        &mut dyn FnMut(&mut bool, u32) -> Result<()>,
    ) -> Result<T>,
) -> Result<T> {
    let _work = WORK.try_lock().map_err(|_| "App change in progress")?;
    let mut db = State::read()?;
    if let Some((saved, Some(name))) = restore {
        let (plan, secrets, kept) = back::recreate(id, pool, saved, &mut db)?;
        let space = RestoreSpace::new(&plan, kept.data_gib)?;
        let root = plan.storage.root.clone();
        let local = json!({"users":plan.users});
        let mut pending = Some((plan, secrets, kept));
        return work(local, Path::new(&root), Some(space), &mut |safe, limit| {
            let (mut plan, secrets, kept) = pending.take().ok_or("Already restored")?;
            plan.stack.data_gib = limit;
            if let Err(error) = put(
                &mut db,
                plan,
                secrets,
                Some(kept),
                String::new(),
                false,
                Some(name.into()),
            ) {
                // A failed directory sync can follow a successful rename.
                *safe = State::read().is_ok_and(|s| !s.apps.contains_key(id));
                return Err(error);
            }
            Ok(())
        });
    }
    let mut r = db
        .apps
        .get(id)
        .ok_or("Review and install this custom stack first")?
        .clone();
    confirm_pool(pool, Some(&r.plan.stack.pool), false)?;
    let starting = restore.is_none() && r.desired && r.status == "starting";
    if !r.prepared || r.in_flight.is_some() || r.cleanup_pending || starting {
        return Err("Wait for the stack change to finish".into());
    }
    let _pins = storage::verify(&r.plan, &r.storage_id)?;
    let config = json!({"stack":r.plan.stack,"users":r.plan.users,"images":r.plan.images,"secrets":r.secrets});
    if let Some((saved, _)) = restore {
        let mut stack = saved["stack"].clone();
        stack["pool"] = json!(r.plan.stack.pool);
        if stack != config["stack"]
            || saved["images"] != config["images"]
            || saved["secrets"] != config["secrets"]
        {
            return Err(
                "Review the matching stack, images and secrets before restoring data".into(),
            );
        }
    }
    let resume = |r: &mut Record| -> Result<()> {
        if r.desired {
            loop {
                if fenced.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("Cancelled because stack storage was withdrawn".into());
                }
                if runtime::reconcile(r, &db)? {
                    break;
                }
            }
            runtime::check_running(r)?;
            runtime::persist(&lock()?, r)?;
        }
        Ok(())
    };
    let root = r.plan.storage.root.clone();
    let mut activated = false;
    let mut blocked = false;
    let outcome = (|| {
        if r.desired {
            runtime::admit(&lock()?, &r)?;
            runtime::pause(&r)?;
        }
        // Keep the admitted container IDs across capture. During restore the
        // caller still owns both volume trees while activation is attempted.
        let space = restore
            .map(|_| RestoreSpace::new(&r.plan, r.plan.stack.data_gib))
            .transpose()?;
        let limit = space.as_ref().map(|s| s.temporary);
        work(config, Path::new(&root), space, &mut |can_rollback, _| {
            r.plan.restore_limit = limit;
            let started = resume(&mut r);
            r.plan.restore_limit = None;
            if let Err(error) = started {
                if let Err(stop) = runtime::pause(&r) {
                    blocked = true;
                    *can_rollback = false;
                    return Err(format!("{error}. Cannot stop restored services: {stop}"));
                }
                r.in_flight = None;
                runtime::persist(&lock()?, &r)?;
                return Err(error);
            }
            activated = true;
            Ok(())
        })
    })();
    if let Err(error) = &outcome
        && activated
        && r.desired
        && half_moved.get()
        && let Err(stop) = runtime::pause(&r).or_else(|_| runtime::stop(&r))
    {
        return Err(format!("{error}. Cannot stop restored services: {stop}"));
    }
    if !activated
        && !blocked
        && !half_moved.get()
        && let Err(restart) = resume(&mut r)
    {
        return Err(match outcome {
            Err(error) => format!("{error}. Restart also failed: {restart}"),
            Ok(_) => format!("Could not restart stack: {restart}"),
        });
    }
    outcome
}

fn recover_before_removal(id: &str) -> Result<()> {
    let apps = super::Apps::system(StateFiles::system());
    super::backup::before_removal(&apps, &format!("custom:{id}"))
}

fn refuse_restore(id: &str) -> Result<()> {
    let apps = super::Apps::system(StateFiles::system());
    super::backup::refuse_pending(&apps.state, &format!("custom:{id}"))
}

pub(super) fn settle(
    id: &str,
    root: &Path,
    done: bool,
    snapshot: Option<&str>,
    work: impl FnOnce(bool) -> Result<()>,
) -> Result<bool> {
    let _work = WORK.lock().map_err(|_| "App change failed")?;
    let mut db = State::read()?;
    let Some(mut r) = db.apps.remove(id) else {
        let kept = kept::find(&db, id)?;
        if Path::new(&kept.held().data.root) != root {
            return Err("The kept data is on another pool".into());
        }
        work(false)?;
        kept.held().reset_limit(kept.data_gib)?;
        if let Some(name) = snapshot {
            kept.held().discard_restore_point(name)?;
        }
        return Ok(true);
    };
    if Path::new(&r.plan.storage.root) != root {
        return Err("The stack now keeps its data elsewhere".into());
    }
    storage::Held::of(&r).verify()?;
    let committed = snapshot.is_some_and(|name| {
        r.before_restore
            .as_ref()
            .is_some_and(|(saved, _)| saved == name)
    });
    if !done && !committed {
        runtime::stop(&r)?;
        r.containers.clear();
        r.in_flight = None;
        r.cleanup_pending = false;
        runtime::persist(&lock()?, &r)?;
    }
    work(committed)?;
    storage::Held::of(&r).reset_limit(r.plan.stack.data_gib)?;
    storage::verify(&r.plan, &r.storage_id)?;
    Ok(true)
}

pub(crate) fn last_logs(app: &str) -> Option<String> {
    State::read().ok()?.apps.get(app)?.last_logs.clone()
}
