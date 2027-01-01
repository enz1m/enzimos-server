//! One bounded restic worker. Only the local inventory can supply filesystem
//! roots. Never return backend output or command errors containing secrets.
use crate::{apps::Apps, files::smart_tree, safe_fs, storage, vms::Vms};
use enzimos_server_protocol::PoolKind;
use enzimos_server_vms::names;
use rustix::{
    fs::{self, AtFlags, Mode, OFlags},
    process::{Pid, Signal, kill_process, kill_process_group},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt, process::ExitStatusExt};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::fd::{AsRawFd, OwnedFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
mod bring;
mod bring_smart;

pub(crate) fn restored(path: &str, stage: &str) -> bool {
    bring::marked(std::path::Path::new(path), stage).is_some()
}
pub(crate) use bring::{coming_back, start as start_restore};
mod bring_vm;
mod everything;
mod inventory;
use inventory::Inventory;
mod tryout;
mod vm;
type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "Check the repository, credentials and backup options.";
const FAILED: &str =
    "Restic failed. Check connectivity, repository password, permissions and available space.";
const PASSWORD: &str = "Repository password rejected.";
const KEY: &str = "The storage server refused the access key or sign-in. Update the credentials.";
const HOST_KEY_TYPE: &str =
    "Use the storage server's Ed25519, ECDSA P-384, ECDSA P-521 or ML-DSA-44 host key.";
const HOST_KEY: &str = "The storage server's host key does not match the saved one. If you did not change the server, do not continue.";
const UNREACHABLE: &str =
    "The storage server could not be reached. Check that it is online and the address is right.";
const GAVE_WAY: &str =
    "The backup stopped because a Smart Pool needed its disks. It starts again by itself.";
const NO_SPACE: &str = "There is not enough free space for the backup.";
const NOT_ALLOWED: &str =
    "The key or folder does not allow this. Check its permissions at the destination.";
const NO_REPOSITORY: &str = "There is no backup repository at this address.";
const LOCKED: &str = "Another backup is using this repository. Try again later.";
const IN_USE: &str = "Another computer is using this backup place. Try again later.";
const NOT_HERE: &str = "Its pool is not here, or it is locked.";
const NO_MEMORY: &str = "This server ran out of memory during the backup job. Try again when less is running, or add memory.";
const UNREADABLE: &str = "Some files could not be read, so the backup is not complete.";
const UNAVAILABLE: &str = "A selected location is unavailable or no longer mounted.";
const NO_DISK: &str = "The backup disk is not connected, or it is shared or read-only. Connect it under Disks. Nothing was saved.";
const NO_POOL: &str = "The pool or folder for this backup is not available. Nothing was saved.";
const NOTHING: &str = "None of the selected locations is available. Nothing was saved.";
const PLACE: &str = "Choose a folder on a pool or on a disk connected under Disks.";
const INSIDE: &str = "The backup folder is inside a folder it would save. Choose another place.";
const DEST: &str = "Choose a writable location and a new name. Existing files are never replaced.";
const EXISTS: &str = "There is already something with this name. Nothing was replaced. Choose another name or place.";
const DAMAGED: &str = "The whole backup was read, and parts of it are damaged or missing.";
const OCCUPIED: &str =
    "There is already a backup at this place. Open it with its key, or choose another folder.";
const TAG: &str = "enzimos-cloud";
const ALL_TAG: &str = "everything";
/// On every other copy that has all it was to hold. Earlier ones, and those that
/// broke off, don't have it.
const WHOLE: &str = "whole";
const CONFIG: &str = "settings.enzimos-backup";

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Plan {
    kind: String,
    endpoint: String,
    region: String,
    access: String,
    secret: String,
    host_key: String,
    password: String,
    drive_id: String,
    drive_type: String,
    sources: Vec<String>,
    /// Everything but `except`, in place of `sources`.
    all: bool,
    except: Vec<String>,
    keep: u16,
    limit: u32,
    series: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Request {
    action: String,
    id: String,
    plan: Plan,
    known: Vec<String>,
    endpoints: Vec<String>,
    /// What things are called that can't be read now.
    #[serde(skip)]
    names: HashMap<String, String>,
    /// What can't be read because its pool is kept locked.
    #[serde(skip)]
    resting: Vec<String>,
    config: String,
    /// Files that came back bad from the last try.
    again: Vec<String>,
    manual: bool,
    account: String,
    uid: String,
    snapshot: String,
    path: String,
    folder: bool,
    destination: String,
    name: String,
    run: String,
    item: String,
    agreed: String,
    accept_partial: bool,
    share_only: bool,
    restored_folders: HashMap<String, String>,
    /// How the pool that a folder comes from protected it.
    kind: String,
    /// How many more folders come back to the same pool.
    others: u32,
    people: Vec<storage::smart_pools::bring::Person>,
    /// Who had the folder and has no account here.
    absent: Vec<String>,
    previous_versions: Option<bool>,
    left: Vec<(String, String)>,
    owed: Vec<everything::Owed>,
}

#[derive(Default)]
struct Source {
    id: String,
    path: PathBuf,
    writable: bool,
    smart: Option<storage::smart_pools::Folder>,
    /// The mount of a Smart folder that isn't shared.
    home: Option<String>,
    /// Closed Smart folders are read from their home but saved under the same
    /// path as an open folder. The original path still pins the live source.
    published: Option<PathBuf>,
    live: Option<(PoolKind, String)>,
    array: Option<storage::state::ManagedPool>,
    stop: Option<Apps>,
    /// What an app is called.
    name: Option<String>,
    definition: Option<Value>,
    /// Only the data is left of this app.
    removed: bool,
}
/// What can be read now. A backup saves the rest when some storage can't be
/// listed, and reports what it missed.
fn inventory(
    apps: &Apps,
    vms: &Vms,
    req: &mut Request,
    missed: &mut Vec<String>,
) -> Result<Vec<Source>> {
    let mut sources = Vec::new();
    let state = &apps.storage;
    let backup = req.action == "backup";
    let pools = match state.workloads_checked() {
        Err(_) if backup => Default::default(),
        pools => pools.map_err(|_| UNAVAILABLE)?,
    };
    let arrays: Vec<_> = (pools.pools.iter())
        .filter(|p| storage::array::whole(p))
        .collect();
    let array = |dataset: &str| {
        let pool = dataset.split('/').next();
        let array = arrays.iter().find(|p| Some(p.name.as_str()) == pool);
        array.map(|p| (*p).clone())
    };
    let there = |dataset: &str, path: &str| match array(dataset) {
        Some(_) => safe_fs::open_dir(Path::new(path)).is_ok(),
        None => storage::mounted_exactly_in(&pools.pools, dataset, path),
    };
    for s in &pools.shares {
        if there(&s.source, &s.path) {
            sources.push(Source {
                id: format!("share:{}", s.name),
                array: array(&s.source),
                path: (&s.path).into(),
                writable: !s.read_only,
                ..Source::default()
            });
        }
    }
    for (app, _) in apps.scan_installed(|id| missed.push(format!("app:{id}"))) {
        if storage::mounted_exactly_in(&pools.pools, &app.dataset, &app.data_path) {
            let kind = pools.pools.iter().find(|p| p.name == app.pool);
            let definition = crate::apps::back::saved(&app);
            sources.push(Source {
                id: format!("app:{}", app.id),
                path: app.data_path.into(),
                writable: true,
                live: kind.map(|p| (p.kind, app.dataset)),
                name: Some(app.name),
                definition: Some(definition),
                ..Source::default()
            });
        }
    }
    let own = match crate::apps::custom::saved() {
        Err(_) if backup => Vec::new(),
        own => own.map_err(|_| UNAVAILABLE)?,
    };
    for app in own {
        let id = format!("custom:{}", app.id);
        if storage::mounted_exactly_in(&pools.pools, &app.dataset, &app.root) {
            let kind = pools.pools.iter().find(|p| p.name == app.pool);
            sources.push(Source {
                id,
                path: app.root.into(),
                writable: true,
                live: kind.map(|p| (p.kind, app.dataset)),
                name: Some(app.name),
                definition: Some(app.definition),
                ..Source::default()
            });
        } else if backup {
            req.names.insert(id, app.name);
        }
    }
    for left in crate::apps::back::left(apps, &pools.pools) {
        if storage::mounted_exactly_in(&pools.pools, &left.dataset, &left.path) {
            let kind = pools.pools.iter().find(|p| p.name == left.pool);
            sources.push(Source {
                id: left.id,
                path: left.path.into(),
                writable: true,
                live: kind.map(|p| (p.kind, left.dataset)),
                name: Some(left.name),
                definition: Some(left.definition),
                removed: true,
                ..Source::default()
            });
        }
    }
    let known: Vec<_> = sources.iter().map(|s| s.path.clone()).collect();
    for dataset in own_folders(&pools) {
        let path = format!("{}/{dataset}", storage::POOL_ROOT);
        if !known.contains(&PathBuf::from(&path)) && there(&dataset, &path) {
            sources.push(Source {
                array: array(&dataset),
                id: format!("folder:{dataset}"),
                path: path.into(),
                writable: true,
                ..Source::default()
            });
        }
    }
    let configs = vms.scan_configs(|name, why| {
        tracing::warn!(why, "ignoring a VM");
        if let Some(name) = name {
            missed.push(format!("vm:{name}"));
        }
    });
    for (config, paths) in configs {
        sources.push(Source {
            id: format!("vm:{}", config.name),
            path: paths.dir().into(),
            ..Source::default()
        });
    }
    let smart = match storage::smart_pools::readiness::backup_sources() {
        Err(_) if backup => Vec::new(),
        smart => smart.map_err(|_| UNAVAILABLE)?,
    };
    let shown = smart.iter().map(|(folder, _)| folder.id.clone()).collect();
    match storage::smart_pools::backup::unshared(&shown) {
        Ok(found) => sources.extend(found.into_iter().map(|u| Source {
            id: format!("smart:{}", u.folder.id),
            path: u.path.into(),
            smart: Some(u.folder),
            home: Some(u.home),
            published: Some(u.published.into()),
            ..Source::default()
        })),
        Err(e) => tracing::error!(%e, "unshared Smart folders not listed"),
    }
    for (folder, path) in smart {
        sources.push(Source {
            id: format!("smart:{}", folder.id),
            path: path.into(),
            writable: storage::smart_pools::readiness::can_restore(&folder, &req.uid, &req.account),
            smart: Some(folder),
            ..Source::default()
        });
    }
    Ok(sources)
}

/// The folders that people made on pools, shared or not.
fn own_folders(state: &storage::state::Durable) -> Vec<String> {
    let made = |pool: &storage::state::ManagedPool| match pool.kind {
        PoolKind::Array => storage::array::folders(&pool.name),
        _ => pool.datasets.clone(),
    };
    let mut folders: Vec<_> = state.pools.iter().flat_map(made).collect();
    folders.retain(|dataset| {
        storage::shares::valid_dataset(dataset)
            && !crate::apps::boundary::reserved(dataset)
            && !enzimos_server_vms::names::is_reserved_dataset(dataset)
            && state.backups.as_ref() != Some(dataset)
    });
    folders
}

impl Source {
    fn backup_path(&self) -> &Path {
        self.published.as_deref().unwrap_or(&self.path)
    }

    /// The mount of a Smart folder, which its pool can need back at any time.
    fn on_loan(&self) -> Option<&str> {
        let shared = self.smart.as_ref().and_then(|_| self.path.to_str());
        self.home.as_deref().or(shared)
    }
    fn label(&self) -> &str {
        match (&self.name, &self.smart) {
            (Some(name), _) => name,
            (None, Some(folder)) => &folder.name,
            _ => self.id.split_once(':').map_or(&self.id, |(_, name)| name),
        }
    }
}

#[derive(Default)]
struct Job {
    id: String,
    action: String,
    all: bool,
    /// With `all`, what is left out.
    sources: Vec<String>,
    cancel: Arc<AtomicBool>,
    bytes: AtomicU64,
    total: AtomicU64,
    /// Bytes that a pool needs more to bring something back.
    missing: AtomicU64,
    added: Mutex<Option<u64>>,
    snapshot: Mutex<Option<String>>,
    repository_bytes: Mutex<Option<u64>>,
    phase: Mutex<String>,
    homes: Mutex<Vec<String>>,
    /// Keeps a local place mounted.
    held: Mutex<Option<File>>,
    refreshed_token: Mutex<Option<String>>,
    stopped: Mutex<Vec<String>>,
    storage: std::sync::OnceLock<storage::state::StateFiles>,
    /// Smart folders that are copied from where their pool has them mounted.
    readings: Mutex<Vec<storage::smart_pools::backup::Reading>>,
    result: Mutex<Option<Result<Value>>>,
}
static ACTIVE: Mutex<Option<Arc<Job>>> = Mutex::new(None);
pub(crate) static UPDATE_GATE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The workload watcher must be able to drain an active transfer before
/// retiring a Smart app mount, even while the remote peer is stalled.
pub(crate) fn cancel_home(name: &str) -> bool {
    let active = ACTIVE.lock().unwrap();
    if let Some(job) = active.as_ref()
        && job.result.lock().unwrap().is_none()
        && job.homes.lock().unwrap().iter().any(|home| home == name)
    {
        job.cancel.store(true, Relaxed);
        return true;
    }
    false
}

/// Whether an off-site copy is reading `source` right now.
pub(crate) fn copying(source: &str) -> bool {
    let active = ACTIVE.lock().unwrap();
    active.as_ref().is_some_and(|job| {
        job.action == "backup"
            && job.all != job.sources.iter().any(|s| s == source)
            && job.result.lock().unwrap().is_none()
    })
}

impl Job {
    fn status(&self) -> Value {
        let result = self.result.lock().unwrap();
        let mut status = json!({"id":self.id,"action":self.action,"bytes":self.bytes.load(Relaxed),"total":self.total.load(Relaxed),"missing":self.missing.load(Relaxed),
            "bytesAdded":*self.added.lock().unwrap(),"repositoryBytes":*self.repository_bytes.lock().unwrap(),"phase":*self.phase.lock().unwrap(),"stopped":*self.stopped.lock().unwrap(),"done":result.is_some(),
            "error":result.as_ref().and_then(|r|r.as_ref().err()),"data":result.as_ref().and_then(|r|r.as_ref().ok()),"refused":matches!(&*result,Some(Err(EXISTS))),"damaged":matches!(&*result,Some(Err(DAMAGED))),"diskAway":matches!(&*result,Some(Err(NO_DISK))),"away":matches!(&*result,Some(Err(NO_DISK|NO_POOL|NOT_HERE|bring_smart::BUSY|UNREACHABLE|LOCKED|IN_USE|crate::apps::back::NO_DOCKER))),"gaveWay":matches!(&*result,Some(Err(GAVE_WAY))),"occupied":matches!(&*result,Some(Err(OCCUPIED)))});
        if let Some(tok) = self.refreshed_token.lock().unwrap().as_ref() {
            status["refreshedToken"] = json!(tok);
        }
        status
    }
    fn check(&self) -> Result<()> {
        if self.cancel.load(Relaxed) {
            Err("Cancelled")
        } else if self
            .readings
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.going().is_err())
        {
            Err(GAVE_WAY)
        } else {
            Ok(())
        }
    }
}
pub(crate) fn request(apps: Apps, vms: Vms, raw: &str) -> Result<Value> {
    let mut req: Request = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if req.action == "reconnect" {
        let scheduled = crate::apps::backup::scheduled_mounts(&apps)
            .map_err(|_| "Cannot read the app backup schedule")?;
        let names = req
            .endpoints
            .iter()
            .filter_map(|path| {
                let (external, rest) = local_root(path)?;
                external.then_some(rest.split_once('/')?.0)
            })
            .chain(scheduled.iter().map(String::as_str))
            .collect();
        return Ok(json!(storage::mounts::reconnect_backups(
            &apps.storage,
            names
        )));
    }
    if req.action == "sources" {
        let sizes = sizes();
        let size = |s: &Source| {
            let dataset = s.path.strip_prefix(storage::POOL_ROOT).ok()?;
            sizes.get(dataset.to_str()?).copied()
        };
        return Ok(Value::Array(
            inventory(&apps, &vms, &mut req, &mut Vec::new())?
                .iter()
                .map(|s| json!({"id":s.id,"path":s.path,"writable":s.writable,"name":s.smart.as_ref().map(|f| &f.name).or(s.name.as_ref()),"bytes":size(s),"removed":s.removed}))
                .collect(),
        ));
    }
    if req.action == "places" {
        return places(&apps);
    }
    let mut active = ACTIVE.lock().unwrap();
    if matches!(req.action.as_str(), "status" | "cancel") {
        let Some(job) = active.as_ref().filter(|j| j.id == req.id) else {
            return Ok(Value::Null);
        };
        if req.action == "cancel" {
            job.cancel.store(true, Relaxed);
        }
        return Ok(job.status());
    }
    if active
        .as_ref()
        .is_some_and(|j| j.result.lock().unwrap().is_none())
    {
        return Err("Another backup task is running. Try again when it finishes.");
    }
    let restarting = "A server update is preparing to restart. Try the backup or restore again after the update.";
    let gate = UPDATE_GATE.try_read().map_err(|_| restarting)?;
    if crate::update::scheduled_update_preparing() {
        return Err(restarting);
    }
    let job = Arc::new(Job {
        id: req.id.clone(),
        action: req.action.clone(),
        all: req.plan.all,
        sources: match req.plan.all {
            true => req.plan.except.clone(),
            false => req.plan.sources.clone(),
        },
        ..Job::default()
    });
    let status = job.status();
    *active = Some(job.clone());
    let runtime = tokio::runtime::Handle::try_current().ok();
    std::thread::spawn(move || {
        let _gate = gate;
        let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
        let result = (|| {
            if req.action == "bring-forget" {
                return bring::forget(&req, &vms);
            }
            if req.action == "bring" && req.share_only {
                return bring_smart::share(&req);
            }
            let local = req.plan.kind == "local";
            if local {
                let (folder, pool) = hold_destination(&apps.storage, &req.plan.endpoint)?;
                let _ = job.storage.set(apps.storage.clone());
                job.homes.lock().unwrap().extend(pool);
                *job.held.lock().unwrap() = Some(folder);
            }
            let (action, plan) = (req.action.clone(), req.plan.clone());
            // What is here is listed after the wait for the place, as it can change meanwhile.
            run(&job, &action, &plan, |dir| {
                let mut missed = Vec::new();
                let mut sources = if matches!(req.action.as_str(), "backup" | "restore" | "try")
                    || local && matches!(req.action.as_str(), "init" | "connect")
                {
                    inventory(&apps, &vms, &mut req, &mut missed)?
                } else {
                    vec![]
                };
                if req.plan.all {
                    let (ids, names) = everything::sources(&apps, &req, &sources, &missed);
                    req.plan.sources = ids;
                    req.names.extend(names);
                }
                if req.action == "backup" {
                    req.resting = everything::resting(&apps, &req, &sources, &missed);
                }
                for s in &mut sources {
                    if s.live.is_some()
                        && !s.removed
                        && (req.plan.all || s.id.starts_with("custom:"))
                    {
                        s.stop = Some(apps.clone());
                    }
                    if ["app:", "custom:", "vm:"]
                        .iter()
                        .any(|k| s.id.starts_with(k))
                        && (req.plan.sources.contains(&s.id) && req.action == "backup"
                            || req.action == "restore"
                                && req.destination == "original"
                                && Path::new(&req.path).starts_with(&s.path))
                        && let Ok(rel) = s.path.strip_prefix(storage::POOL_ROOT)
                        && let Some(home) = rel.iter().next().and_then(|v| v.to_str())
                    {
                        job.homes.lock().unwrap().push(home.into());
                    }
                }
                if matches!(req.action.as_str(), "init" | "connect" | "backup")
                    && local
                    && sources.iter().any(|s| {
                        req.plan.sources.contains(&s.id)
                            && (Path::new(&req.plan.endpoint).starts_with(&s.path)
                                || Path::new(&req.plan.endpoint).starts_with(s.backup_path()))
                    })
                {
                    return Err(INSIDE);
                }
                run_in_dir(&job, &req, &sources, &vms, dir)
            })
        })();
        job.readings.lock().unwrap().clear();
        *job.held.lock().unwrap() = None;
        *job.result.lock().unwrap() = Some(result);
    });
    Ok(status)
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn valid_rclone_path(s: &str) -> bool {
    let trimmed = s.trim_matches('/');
    !trimmed.is_empty()
        && trimmed.len() <= 256
        && !s.starts_with('-')
        && !s.contains(['\n', '\r', '\0', ':'])
        && !trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn local_root(s: &str) -> Option<(bool, &str)> {
    let external = s
        .strip_prefix(storage::mounts::ROOT)
        .and_then(|rest| rest.strip_prefix('/'))
        .map(|rest| (true, rest));
    external
        .or_else(|| s.strip_prefix("/srv/pools/").map(|rest| (false, rest)))
        .filter(|(_, rest)| !rest.is_empty() && !rest.starts_with('/'))
}

fn valid_local_repo(s: &str) -> bool {
    local_root(s).is_some()
        && s.len() <= 512
        && !s.contains(['\n', '\r', '\0'])
        && !s.split('/').any(|seg| seg == "." || seg == "..")
        && s.strip_prefix("/srv/pools/")
            .is_none_or(|rel| !crate::apps::boundary::reserved(rel))
}

fn sizes() -> HashMap<String, u64> {
    let list = storage::try_run("zfs", &["list", "-H", "-p", "-o", "name,refer"]);
    let row = |line: &str| {
        let (name, used) = line.split_once('\t')?;
        Some((name.to_owned(), used.trim().parse().ok()?))
    };
    list.iter()
        .flat_map(|l| l.lines())
        .filter_map(row)
        .collect()
}

fn places(apps: &Apps) -> Result<Value> {
    let place = |root: String, disk: bool| {
        let held = hold_destination(&apps.storage, &format!("{root}/new")).ok()?;
        let stat = rustix::fs::fstatvfs(&held.0).ok()?;
        let name = root.rsplit('/').next()?;
        Some(json!({"path":root,"name":name,"disk":disk,
            "total":stat.f_blocks.saturating_mul(stat.f_frsize),
            "free":stat.f_bavail.saturating_mul(stat.f_frsize)}))
    };
    let disk = |name: &str| {
        let name = name.strip_prefix(storage::mounts::PREFIX)?;
        let (path, _) = storage::mounts::mounted(&apps.storage, name)?;
        place(path, true)
    };
    let disks = storage::mounts::destinations(&apps.storage);
    // Each one that doesn't answer takes a while.
    let disks: Vec<_> = std::thread::scope(|all| {
        let asked: Vec<_> = disks.iter().map(|name| all.spawn(|| disk(name))).collect();
        asked.into_iter().filter_map(|a| a.join().ok()?).collect()
    });
    let pools = apps.storage.workloads_checked().map_err(|_| NO_POOL)?.pools;
    let pools = pools.iter().filter_map(|p| {
        let mut place = place(format!("{}/{}", storage::POOL_ROOT, p.name), false)?;
        place["apps"] = json!(storage::smart_pools::workloads::is_alias(&p.name));
        Some(place)
    });
    let smart = bring_smart::places();
    Ok(disks.into_iter().chain(pools).chain(smart).collect())
}

/// Opens the disk or dataset a local repository is on, so that it can't be
/// unmounted while restic runs, and returns its pool. restic creates missing
/// folders: without the mount it would fill the system disk instead.
fn hold_destination(
    state: &storage::state::StateFiles,
    endpoint: &str,
) -> Result<(File, Option<String>)> {
    if !valid_local_repo(endpoint) {
        return Err(PLACE);
    }
    let (external, rest) = local_root(endpoint).ok_or(INVALID)?;
    let name = rest.split('/').next().unwrap_or_default();
    let held = if external {
        let mount = format!("{}{name}", storage::mounts::PREFIX);
        let folder = storage::mounts::destination(state, &mount)
            .ok()
            .flatten()
            .ok_or(NO_DISK)?;
        (folder, None)
    } else {
        let pools = state.workloads_checked().map_err(|_| NO_POOL)?.pools;
        let pool = pools.iter().find(|p| p.name == name).ok_or(NO_POOL)?;
        state.require_open(name).map_err(|_| NO_POOL)?;
        let dataset = pool
            .datasets
            .iter()
            .filter(|d| Path::new(rest).starts_with(d))
            .max_by_key(|d| d.len())
            .map_or(name, String::as_str);
        let path = format!("{}/{dataset}", storage::POOL_ROOT);
        if dataset != name && !storage::mounted_exactly_in(&pools, dataset, &path) {
            return Err(NO_POOL);
        }
        let folder = safe_fs::open_dir(Path::new(&path)).map_err(|_| NO_POOL)?;
        (folder.into(), Some(name.to_owned()))
    };
    let existing = Path::new(endpoint)
        .ancestors()
        .find(|p| p.symlink_metadata().is_ok())
        .ok_or(INVALID)?;
    if std::fs::canonicalize(existing).ok().as_deref() != Some(existing) {
        return Err(PLACE);
    }
    Ok(held)
}

fn valid_rclone_token(s: &str) -> bool {
    if s.is_empty() || s.len() > 16384 || s.contains(['\n', '\r', '\0']) {
        return false;
    }
    serde_json::from_str::<Value>(s).is_ok_and(|v| {
        v.as_object().is_some_and(|m| {
            m.get("access_token")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty())
        })
    })
}

fn read_refreshed_rclone_token(dir: &Path, original: &str) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("rclone.conf")).ok()?;
    let mut in_remote = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_remote = trimmed == "[remote]";
            continue;
        }
        if in_remote
            && let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == "token"
        {
            let val = v.trim();
            if valid_rclone_token(val) && val != original {
                return Some(val.to_owned());
            }
        }
    }
    None
}

/// Whether the place still answers after something failed there, so that the
/// failure says something about the backup.
fn still_there(job: &Job, p: &Plan, dir: &Path, phase: &str) -> Result<()> {
    if let Some(state) = job.storage.get() {
        hold_destination(state, &p.endpoint)?;
    }
    let mut ask = repository(p, dir)?;
    ask.args(["--no-lock", "cat", "config"]);
    let gone = match local_root(&p.endpoint) {
        Some((true, _)) if p.kind == "local" => NO_DISK,
        _ if p.kind == "local" => NO_POOL,
        _ => UNREACHABLE,
    };
    let answer = execute(job, ask, phase, None).map(drop);
    answer.map_err(|e| match e {
        FAILED | NO_REPOSITORY => gone,
        e => e,
    })
}

fn repository(p: &Plan, dir: &Path) -> Result<Command> {
    if p.password.chars().count() < 12
        || p.password.trim() != p.password
        || p.password.contains(['\n', '\r', '\0'])
        || !(1..=3650).contains(&p.keep)
        || p.limit > 1_000_000
        || !token(&p.series)
        || p.sources.len() > 256
    {
        return Err(INVALID);
    }
    let mut cmd = Command::new("/usr/bin/restic");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir)
        .env("RESTIC_PASSWORD", &p.password)
        .env("RESTIC_PROGRESS_FPS", "1")
        .current_dir(dir)
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .args([
            "--no-cache",
            "--limit-upload",
            &p.limit.to_string(),
            "--limit-download",
            &p.limit.to_string(),
        ]);
    match p.kind.as_str() {
        "gdrive" | "onedrive" | "dropbox" => {
            if !valid_rclone_path(&p.endpoint) || !valid_rclone_token(&p.secret) {
                return Err(INVALID);
            }
            let rclone_type = match p.kind.as_str() {
                "gdrive" => "drive",
                "onedrive" => "onedrive",
                "dropbox" => "dropbox",
                _ => unreachable!(),
            };
            if !p.access.is_empty()
                && (p.access.contains(['\n', '\r', '\0']) || p.access.len() > 512)
            {
                return Err(INVALID);
            }
            if !p.host_key.is_empty()
                && (p.host_key.contains(['\n', '\r', '\0']) || p.host_key.len() > 512)
            {
                return Err(INVALID);
            }
            if !p.drive_id.is_empty()
                && (p.drive_id.contains(['\n', '\r', '\0']) || p.drive_id.len() > 256)
            {
                return Err(INVALID);
            }
            if !p.drive_type.is_empty()
                && (p.drive_type.contains(['\n', '\r', '\0']) || p.drive_type.len() > 64)
            {
                return Err(INVALID);
            }
            let conf_path = dir.join("rclone.conf");
            // Keep any refreshed token rclone wrote during an earlier command in this job.
            if !conf_path.exists() {
                let mut conf = format!("[remote]\ntype = {rclone_type}\ntoken = {}\n", p.secret);
                if !p.access.is_empty() {
                    conf.push_str(&format!("client_id = {}\n", p.access));
                }
                if !p.host_key.is_empty() {
                    conf.push_str(&format!("client_secret = {}\n", p.host_key));
                }
                if p.kind == "onedrive" {
                    if !p.drive_id.is_empty() {
                        conf.push_str(&format!("drive_id = {}\n", p.drive_id));
                    }
                    if !p.drive_type.is_empty() {
                        conf.push_str(&format!("drive_type = {}\n", p.drive_type));
                    }
                }
                std::fs::write(&conf_path, conf).map_err(|_| FAILED)?;
                std::fs::set_permissions(&conf_path, std::fs::Permissions::from_mode(0o600))
                    .map_err(|_| FAILED)?;
            }
            let folder = p.endpoint.trim_matches('/');
            cmd.env("RCLONE_CONFIG", &conf_path)
                .env("RESTIC_REPOSITORY", format!("rclone:remote:{folder}"));
            return Ok(cmd);
        }
        "local" => {
            if !valid_local_repo(&p.endpoint) {
                return Err(INVALID);
            }
            cmd.env("RESTIC_REPOSITORY", &p.endpoint);
            return Ok(cmd);
        }
        _ => {}
    }
    if p.secret.is_empty() || p.access.is_empty() {
        return Err(INVALID);
    }
    let u = url::Url::parse(&p.endpoint).map_err(|_| INVALID)?;
    if u.host_str().is_none()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.password().is_some()
        || !u.username().is_empty()
        || u.path().trim_matches('/').is_empty()
        || p.endpoint.contains(['\n', '\r', '\0', '@'])
    {
        return Err(INVALID);
    }
    match p.kind.as_str() {
        "s3" if u.scheme() == "https" => {
            cmd.env("RESTIC_REPOSITORY", format!("s3:{u}"))
                .env("AWS_ACCESS_KEY_ID", &p.access)
                .env("AWS_SECRET_ACCESS_KEY", &p.secret);
            if !p.region.is_empty() {
                if !token(&p.region) {
                    return Err(INVALID);
                }
                cmd.env("AWS_DEFAULT_REGION", &p.region);
            }
        }
        "sftp" if u.scheme() == "sftp" && token(&p.access) => {
            let host = u.host_str().ok_or(INVALID)?;
            if !token(host) || p.host_key.contains(['\r', '\n']) {
                return Err(INVALID);
            }
            if ![
                "ssh-ed25519 ",
                "ecdsa-sha2-nistp384 ",
                "ecdsa-sha2-nistp521 ",
                "ssh-mldsa44-ed25519 ",
            ]
            .iter()
            .any(|kind| p.host_key.starts_with(kind))
            {
                return Err(HOST_KEY_TYPE);
            }
            let port = u.port().unwrap_or(22);
            let host_line = if port == 22 {
                host.into()
            } else {
                format!("[{host}]:{port}")
            };
            std::fs::write(dir.join("identity"), format!("{}\n", p.secret.trim()))
                .map_err(|_| FAILED)?;
            std::fs::set_permissions(dir.join("identity"), std::fs::Permissions::from_mode(0o600))
                .map_err(|_| FAILED)?;
            std::fs::write(
                dir.join("known_hosts"),
                format!("{host_line} {}\n", p.host_key),
            )
            .map_err(|_| FAILED)?;
            cmd.env("RESTIC_REPOSITORY",format!("sftp://{}@{}:{}/{}",p.access,host,port,u.path()))
                .args(["-o","sftp.args=-F /dev/null -oBatchMode=yes -oIdentitiesOnly=yes -oStrictHostKeyChecking=yes -oGlobalKnownHostsFile=/dev/null -oUserKnownHostsFile=known_hosts -oConnectTimeout=20 -i identity"]);
        }
        _ => return Err(INVALID),
    }
    Ok(cmd)
}

const SMART_DEST: &str = "Smart restore needs editor access, an existing folder, a new name and available storage. If the share is busy, try again.";

fn smart_error(e: crate::operation::Refusal) -> &'static str {
    match e.0 {
        "exists" => EXISTS,
        "folder-full" => bring::NO_ROOM,
        _ => SMART_DEST,
    }
}

fn destination_error(e: std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => bring::NO_ROOM,
        _ => DEST,
    }
}

fn smart_download(
    job: &Job,
    mut input: impl Read,
    sink: &mut crate::files::smart_file::Sink<'_>,
) -> Result<()> {
    use storage::smart_pools::writers::admission::MAX_PAYLOAD;
    let mut remaining = job.total.load(Relaxed);
    let mut buf = vec![0; remaining.min(MAX_PAYLOAD as u64) as usize];
    while remaining > 0 {
        job.check()?;
        let n = remaining.min(MAX_PAYLOAD as u64) as usize;
        input.read_exact(&mut buf[..n]).map_err(|_| FAILED)?;
        job.check()?;
        sink(&buf[..n]).map_err(smart_error)?;
        remaining -= n as u64;
        job.bytes.fetch_add(n as u64, Relaxed);
    }
    if input.read(&mut [0]).map_err(|_| FAILED)? != 0 {
        return Err(FAILED);
    }
    Ok(())
}

enum Output<'a> {
    SmartFolder(&'a mut smart_tree::Sink<'a>, Inventory),
    Smart(&'a mut crate::files::smart_file::Sink<'a>),
    File(&'a mut File),
    Inventory(&'a Path, &'a mut Inventory, bool),
    Folder(&'a OwnedFd, u32, u32, Inventory),
    Nodes(&'a mut (dyn FnMut(&Value) + Send)),
    Pipe(&'a mut (dyn FnMut(&[u8]) -> Result<()> + Send)),
    Head(u64, &'a mut u64),
}

/// Why restic failed, in fixed words: its own output can hold addresses and
/// credentials and stays here.
fn reason(code: Option<i32>, output: &str) -> &'static str {
    match code {
        Some(3) => return UNREADABLE,
        Some(10) => return NO_REPOSITORY,
        Some(11) => return LOCKED,
        Some(12) => return PASSWORD,
        _ => {}
    }
    let output = output.to_lowercase();
    let known = |text: &str| {
        let any = |parts: &[&str]| parts.iter().any(|p| text.contains(p));
        if any(&["config file already exists", "already initialized"]) {
            Some(OCCUPIED)
        } else if any(&["repository contains errors"]) {
            Some(DAMAGED)
        } else if any(&["host key verification failed", "host key mismatch"]) {
            Some(HOST_KEY)
        } else if any(&[
            "permission denied (",
            "too many authentication failures",
            "access key id",
            "invalidaccesskeyid",
            "signaturedoesnotmatch",
            "signature we calculated",
            "invalid_grant",
            "invalid_client",
            "unauthorized",
            "couldn't fetch token",
        ]) {
            Some(KEY)
        } else if any(&["signal: killed", "out of memory", "cannot allocate memory"]) {
            Some(NO_MEMORY)
        } else if any(&[
            "no space left",
            "disk quota exceeded",
            "storagequotaexceeded",
            "insufficient_space",
            "quotalimitreached",
        ]) {
            Some(NO_SPACE)
        } else if any(&[
            "connection refused",
            "connection timed out",
            "connection reset",
            "i/o timeout",
            "no such host",
            "could not resolve hostname",
            "no route to host",
            "network is unreachable",
            "tls handshake timeout",
        ]) {
            Some(UNREACHABLE)
        } else if any(&[
            "permission denied",
            "access denied",
            "accessdenied",
            "read-only file system",
            "insufficientfilepermissions",
        ]) {
            Some(NOT_ALLOWED)
        } else {
            None
        }
    };
    // Earlier lines can be about something that worked when tried again.
    let last = output.lines().rfind(|l| l.starts_with("fatal:"));
    last.and_then(known)
        .or_else(|| known(&output))
        .unwrap_or(FAILED)
}

fn execute(
    job: &Job,
    mut cmd: Command,
    phase: &str,
    output: Option<Output<'_>>,
) -> Result<Vec<u8>> {
    job.check()?;
    *job.phase.lock().unwrap() = phase.into();
    let mut child = cmd.spawn().map_err(|_| "Cannot start restic.")?;
    storage::stop_first(&child);
    let out = child.stdout.take().ok_or(FAILED)?;
    let err = child.stderr.take();
    let start = Instant::now();
    let restore_failed = &AtomicBool::new(false);
    std::thread::scope(|scope| {
        let errors = scope.spawn(move || {
            let (mut tail, mut line) = (Vec::new(), Vec::new());
            let (mut gone, mut unread) = (false, false);
            if let Some(mut err) = err.map(BufReader::new) {
                while let Ok(1..) = err.read_until(b'\n', &mut line) {
                    if phase == "backup" {
                        match vanished(&line) {
                            Some(true) => gone = true,
                            Some(false) => unread = true,
                            None => {}
                        }
                    }
                    tail.append(&mut line);
                    tail.drain(..tail.len().saturating_sub(16 * 1024));
                }
            }
            let errors = String::from_utf8_lossy(&tail).into_owned();
            (errors, gone && !unread)
        });
        let reader = scope.spawn(move || {
            let mut input = BufReader::new(out);
            let mut data = Vec::new();
            let finish = |input: &mut BufReader<_>, result: Result<()>| {
                // A closed pipe kills restic before it can release its lock.
                // Keep reading while the supervisor asks it to stop.
                if result.is_err() {
                    restore_failed.store(true, Relaxed);
                }
                let drained = std::io::copy(input, &mut std::io::sink());
                result.and(drained.map(drop).map_err(|_| FAILED))
            };
            if let Some(Output::Inventory(root, expected, smart)) = output {
                let result = read_inventory(job, &mut input, root, expected, smart);
                finish(&mut input, result)?;
            } else if let Some(Output::SmartFolder(sink, expected)) = output {
                let result = unpack_smart(job, &mut input, sink, expected);
                finish(&mut input, result)?;
            } else if let Some(Output::Folder(root, uid, gid, expected)) = output {
                let result = unpack_folder(job, &mut input, root, uid, gid, expected);
                finish(&mut input, result)?;
            } else if let Some(Output::Smart(sink)) = output {
                smart_download(job, input, sink)?;
            } else if let Some(Output::Nodes(visit)) = output {
                for line in input.lines() {
                    job.check()?;
                    let line = line.map_err(|_| FAILED)?;
                    visit(&serde_json::from_str(&line).map_err(|_| FAILED)?);
                }
            } else if let Some(Output::Pipe(write)) = output {
                let mut buf = vec![0; 128 * 1024];
                loop {
                    let n = input.read(&mut buf).map_err(|_| FAILED)?;
                    if n == 0 {
                        break;
                    }
                    write(&buf[..n])?;
                }
            } else if let Some(Output::Head(limit, count)) = output {
                *count = std::io::copy(&mut input.take(limit), &mut std::io::sink())
                    .map_err(|_| FAILED)?;
            } else if let Some(Output::File(target)) = output {
                let mut buf = vec![0; 128 * 1024];
                loop {
                    let n = input.read(&mut buf).map_err(|_| FAILED)?;
                    if n == 0 {
                        break;
                    }
                    if job.bytes.load(Relaxed).saturating_add(n as u64) > job.total.load(Relaxed) {
                        return Err(FAILED);
                    }
                    target.write_all(&buf[..n]).map_err(destination_error)?;
                    job.bytes.fetch_add(n as u64, Relaxed);
                }
            } else if phase == "backup" {
                for line in input.lines() {
                    let line = line.map_err(|_| FAILED)?;
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if v["message_type"] == "summary" {
                            *job.added.lock().unwrap() = v["data_added_packed"]
                                .as_u64()
                                .or_else(|| v["data_added"].as_u64());
                            *job.snapshot.lock().unwrap() =
                                v["snapshot_id"].as_str().map(str::to_owned);
                        }
                        if let Some(n) = v["bytes_done"]
                            .as_u64()
                            .or_else(|| v["total_bytes_processed"].as_u64())
                        {
                            job.bytes.store(n, Relaxed)
                        }
                        if let Some(n) = v["total_bytes"].as_u64() {
                            job.total.store(n, Relaxed)
                        }
                    }
                }
            } else if matches!(phase, "snapshots" | "thinning" | "browse" | "stats") {
                input
                    .take(16 * 1024 * 1024 + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| FAILED)?;
                if data.len() > 16 * 1024 * 1024 {
                    return Err("Directory or snapshot list too large.");
                }
            } else {
                std::io::copy(&mut input, &mut std::io::sink()).map_err(|_| FAILED)?;
            }
            Ok(data)
        });
        let timeout = if matches!(
            phase,
            "init"
                | "connect"
                | "browse"
                | "snapshots"
                | "thinning"
                | "stats"
                | "update-credentials"
        ) {
            300
        } else {
            7 * 86400
        };
        let mut stop = None;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|_| FAILED)? {
                break status;
            }
            if (restore_failed.load(Relaxed)
                || job.check().is_err()
                || start.elapsed().as_secs() > timeout)
                && let Some(pid) = Pid::from_raw(child.id() as i32)
            {
                let first = stop.is_none();
                let elapsed = stop.get_or_insert_with(Instant::now).elapsed();
                // Restic needs its transport to remove the repository lock.
                if elapsed.as_secs() >= 5 {
                    let _ = kill_process_group(pid, Signal::KILL);
                } else if first {
                    let _ = kill_process(pid, Signal::INT);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let result = reader.join().map_err(|_| FAILED)?;
        let (errors, only_gone) = errors.join().map_err(|_| FAILED)?;
        job.check()?;
        match result {
            Err(e) if e != FAILED => Err(e),
            _ if stop.is_some() && timeout == 300 => Err(UNREACHABLE),
            _ if stop.is_none() && status.signal() == Some(9) => Err(NO_MEMORY),
            _ if status.code() == Some(3) && only_gone => result,
            _ if !status.success() => Err(reason(status.code(), &errors)),
            result => result,
        }
    })
}

/// Whether an error is only about a file that was deleted or renamed while
/// restic read its folder. None if the line is about no file.
fn vanished(line: &[u8]) -> Option<bool> {
    let v: Value = serde_json::from_slice(line).ok()?;
    (v["message_type"] == "error").then(|| {
        let message = v["error"]["message"].as_str().unwrap_or_default();
        message.ends_with(": no such file or directory")
    })
}

fn directory(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && path[1..]
                .split('/')
                .all(|c| !matches!(c, "" | "." | "..") && !c.contains('\0')))
}
fn file_source(id: &str) -> bool {
    id.starts_with("share:") || id.starts_with("folder:") || id.starts_with("smart:")
}

// Snapshot paths identify the source roots even when the share no longer exists.
fn recorded_bins(
    job: &Job,
    p: &Plan,
    dir: &Path,
    snapshot: &str,
    roots: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    use crate::files::deleted::{BIN, MARK, managed};
    let mut candidates = std::collections::BTreeMap::new();
    for root in roots {
        candidates.insert(root.join(BIN), (None, None));
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut cmd = repository(p, dir)?;
    cmd.args(["--json", "ls", snapshot]).args(candidates.keys());
    let mut visit = |node: &Value| {
        let Some(path) = node["path"].as_str().map(Path::new) else {
            return;
        };
        let rights = node["uid"].as_u64().zip(node["mode"].as_u64());
        if node["type"] == "dir"
            && let Some(entry) = candidates.get_mut(path)
        {
            entry.0 = rights;
        } else if node["type"] == "file"
            && path.file_name().is_some_and(|n| n == MARK)
            && let Some(entry) = path.parent().and_then(|parent| candidates.get_mut(parent))
        {
            entry.1 = rights;
        }
    };
    execute(job, cmd, "browse", Some(Output::Nodes(&mut visit)))?;
    Ok(candidates
        .into_iter()
        .filter_map(|(path, (folder, marker))| managed(folder?, marker?).then_some(path))
        .collect())
}

struct Listing {
    rows: Vec<Value>,
    bins: Vec<PathBuf>,
}

fn listing(
    job: &Job,
    p: &Plan,
    dir: &Path,
    snapshot: &str,
    path: &str,
    selection: Option<&Path>,
) -> Result<Listing> {
    if snapshot.len() != 64 || !snapshot.bytes().all(|b| b.is_ascii_hexdigit()) || !directory(path)
    {
        return Err(INVALID);
    }
    let mut cmd = repository(p, dir)?;
    cmd.args(["--json", "ls", snapshot, path]);
    let bytes = execute(job, cmd, "browse", None)?;
    let mut rows = Vec::new();
    let mut roots = Vec::new();
    for line in bytes.lines() {
        let v: Value = serde_json::from_str(&line.map_err(|_| FAILED)?).map_err(|_| FAILED)?;
        if let Some(paths) = v["paths"].as_array() {
            for source in paths
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| directory(s))
            {
                let root = Path::new(source);
                if root == Path::new(path)
                    || Path::new(path).starts_with(root.join(crate::files::DELETED_BIN))
                    || selection.is_some_and(|sel| root.starts_with(sel))
                {
                    roots.push(root.to_owned());
                }
            }
        }
        if let Some(child) = v["path"].as_str()
            && Path::new(child).parent() == Some(Path::new(path))
            && directory(child)
            && matches!(v["type"].as_str(), Some("dir" | "file"))
        {
            rows.push(json!({"path":child,"type":v["type"],"size":v["size"],"mtime":v["mtime"]}));
        }
    }
    let bins = recorded_bins(job, p, dir, snapshot, &roots)?;
    rows.retain(|row| {
        !bins
            .iter()
            .any(|bin| Path::new(row["path"].as_str().unwrap()).starts_with(bin))
    });
    Ok(Listing { rows, bins })
}

const FOLDER_DEST: &str = "Choose a new folder name in a writable share.";
const UNSUPPORTED: &str = "Only regular files and folders can be recovered together. Choose a folder without links or special files.";

const INCOMPLETE: &str = "The folder could not be restored in full. No copy was saved. Try another snapshot or restore individual files.";

#[derive(Debug, PartialEq, Clone, Copy)]
enum Item {
    Directory,
    Dated,
    File(u64),
}

// A successful restic dump can omit entries, including entire subtrees.
fn read_inventory(
    job: &Job,
    input: impl BufRead,
    root: &Path,
    expected: &mut Inventory,
    smart: bool,
) -> Result<()> {
    let mut found_root = false;
    let mut total = 0u64;
    for line in input.lines() {
        job.check()?;
        let node: Value =
            serde_json::from_str(&line.map_err(|_| INCOMPLETE)?).map_err(|_| INCOMPLETE)?;
        if node["message_type"] == "snapshot" {
            continue;
        }
        let path = Path::new(node["path"].as_str().ok_or(INCOMPLETE)?);
        if path == root && node["type"] == "dir" {
            found_root = true;
            continue;
        }
        let relative = path.strip_prefix(root).map_err(|_| INCOMPLETE)?;
        if expected.skips(relative) {
            continue;
        }
        let item = match node["type"].as_str() {
            Some("dir") => Item::Directory,
            Some("file") => {
                let size = node["size"].as_u64().ok_or(INCOMPLETE)?;
                total = total.checked_add(size).ok_or(INCOMPLETE)?;
                Item::File(size)
            }
            _ => return Err(UNSUPPORTED),
        };
        if smart {
            smart_tree::check_inventory(expected.len() + 1)?;
        }
        expected.add(relative, item)?;
    }
    if !found_root {
        return Err(INCOMPLETE);
    }
    job.total.store(total, Relaxed);
    Ok(())
}

/// The value of a record in the extended header of a tar entry. Values can hold
/// line breaks and empty lines, as the access rights that restic adds do.
fn extended<'a>(mut records: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut found = None;
    while !records.is_empty() {
        let space = records.iter().position(|b| *b == b' ')?;
        let len = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..len)?.strip_suffix(b"\n")?;
        let equals = record.iter().position(|b| *b == b'=')?;
        if record[..equals] == *key.as_bytes() {
            found = Some(&record[equals + 1..]);
        }
        records = &records[len..];
    }
    found
}

/// Reads the tar that restic writes. The tar crate ends an extended header at the first empty
/// line, and then misses long names, names that aren't ASCII and big sizes.
fn visit_folder(
    job: &Job,
    mut input: impl Read,
    mut expected: Inventory,
    mut visit: impl FnMut(&Path, Item, SystemTime, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let text = |field: &[u8]| field.split(|b| *b == 0).next().unwrap_or_default().to_vec();
    let mut records = Vec::new();
    loop {
        job.check()?;
        let mut header = [0; 512];
        input.read_exact(&mut header).map_err(|_| FAILED)?;
        if header == [0; 512] {
            break;
        }
        // Numbers that don't fit the header are in the extended one.
        let number = |key, field| match extended(&records, key) {
            Some(value) => std::str::from_utf8(value)
                .ok()?
                .split('.')
                .next()?
                .parse()
                .ok(),
            None => i64::from_str_radix(std::str::from_utf8(&text(field)).ok()?.trim(), 8).ok(),
        };
        let size = number("size", &header[124..136]).and_then(|n| u64::try_from(n).ok());
        let seconds = number("mtime", &header[136..148]).ok_or(FAILED)?;
        let since = Duration::from_secs(seconds.unsigned_abs());
        let date = match seconds {
            ..0 => UNIX_EPOCH.checked_sub(since),
            _ => UNIX_EPOCH.checked_add(since),
        };
        let size = size.ok_or(FAILED)?;
        let padding = size.next_multiple_of(512) - size;
        let mut entry = (&mut input).take(size);
        if header[156] == b'x' {
            records.clear();
            if size > 16 << 20
                || entry.read_to_end(&mut records).map_err(|_| FAILED)? as u64 != size
            {
                return Err(FAILED);
            }
        } else {
            let mut path = text(&header[..100]);
            if header[257..263] == *b"ustar\0" && header[345] != 0 {
                path = [text(&header[345..500]), path].join(&b'/');
            }
            let path = extended(&records, "path").map_or(path, <[u8]>::to_vec);
            let path = PathBuf::from(std::ffi::OsString::from_vec(path));
            if expected.skips(&path) {
                std::io::copy(&mut entry, &mut std::io::sink()).map_err(|_| FAILED)?;
                if entry.limit() != 0 {
                    return Err(INCOMPLETE);
                }
                input
                    .read_exact(&mut header[..padding as usize])
                    .map_err(|_| FAILED)?;
                records.clear();
                continue;
            }
            let item = match header[156] {
                b'5' => Item::Directory,
                b'0' | 0 => Item::File(size),
                _ => return Err(UNSUPPORTED),
            };
            let date = date.ok_or(FAILED)?;
            let empty = expected.take(&path, item, date)?;
            visit(&path, item, date, &mut entry)?;
            if empty {
                visit(&path, Item::Dated, date, &mut std::io::empty())?;
            }
            if let Some((parent, date)) = expected.finish(&path)? {
                visit(parent, Item::Dated, date, &mut std::io::empty())?;
            }
            if entry.limit() > 0 {
                return Err(FAILED);
            }
            records.clear();
        }
        input
            .read_exact(&mut header[..padding as usize])
            .map_err(|_| FAILED)?;
    }
    std::io::copy(&mut input, &mut std::io::sink()).map_err(|_| FAILED)?;
    if !expected.is_empty() {
        return Err(INCOMPLETE);
    }
    Ok(())
}

fn unpack_smart(
    job: &Job,
    input: impl Read,
    sink: &mut smart_tree::Sink<'_>,
    expected: Inventory,
) -> Result<()> {
    use smart_tree::{Batch, Part};
    let mut batch = Batch::default();
    visit_folder(job, input, expected, |path, item, date, entry| {
        let name = path.to_str().ok_or(UNSUPPORTED)?.to_owned();
        let part = match item {
            Item::Directory => Part::Directory(name),
            Item::Dated => Part::Dated(name, date),
            Item::File(size) => Part::File(name, size, date),
        };
        job.bytes
            .fetch_add(batch.push(part, sink).map_err(smart_error)?, Relaxed);
        if let Item::File(mut remaining) = item {
            while remaining > 0 {
                job.check()?;
                let n = remaining.min(batch.remaining() as u64) as usize;
                let mut data = vec![0; n];
                entry.read_exact(&mut data).map_err(|_| FAILED)?;
                job.bytes.fetch_add(
                    batch.push(Part::Data(data), sink).map_err(smart_error)?,
                    Relaxed,
                );
                remaining -= n as u64;
            }
        }
        Ok(())
    })?;
    job.check()?;
    job.bytes
        .fetch_add(batch.flush(sink).map_err(smart_error)?, Relaxed);
    Ok(())
}

fn unpack_folder(
    job: &Job,
    input: impl Read,
    root: &OwnedFd,
    uid: u32,
    gid: u32,
    expected: Inventory,
) -> Result<()> {
    let mut buffer = vec![0; 128 * 1024];
    visit_folder(job, input, expected, |path, item, date, entry| {
        let name = path.file_name().ok_or(INVALID)?;
        let parent =
            safe_fs::ensure_dirs(root, path.parent().ok_or(INVALID)?, 0o700).map_err(|_| DEST)?;
        if item == Item::Directory {
            let folder = safe_fs::ensure_dirs(&parent, Path::new(name), 0o700).map_err(|_| DEST)?;
            safe_fs::own(&folder, uid, gid, 0o770).map_err(|_| DEST)?;
        } else if item == Item::Dated {
            let folder = safe_fs::open_dir_beneath(root, path).map_err(|_| DEST)?;
            File::from(folder).set_modified(date).map_err(|_| DEST)?;
        } else if let Item::File(mut remaining) = item {
            let fd = fs::openat(
                &parent,
                name,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| DEST)?;
            let mut out = File::from(fd);
            while remaining > 0 {
                job.check()?;
                let n = entry.read(&mut buffer).map_err(|_| FAILED)?;
                if n == 0 {
                    return Err(FAILED);
                }
                out.write_all(&buffer[..n]).map_err(destination_error)?;
                remaining -= n as u64;
                job.bytes.fetch_add(n as u64, Relaxed);
            }
            out.set_modified(date).map_err(|_| DEST)?;
            safe_fs::own(&out.into(), uid, gid, 0o660).map_err(|_| DEST)?;
        }
        Ok(())
    })?;
    Ok(())
}

/// Looked at before the download, so a taken name is refused at once.
fn vacant(folder: &OwnedFd, name: &OsStr) -> Result<()> {
    match fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(_) => Err(DEST),
        Ok(_) => Err(EXISTS),
    }
}

fn taken_or(e: rustix::io::Errno, other: &'static str) -> &'static str {
    if e == rustix::io::Errno::EXIST {
        EXISTS
    } else {
        other
    }
}

const RESTORE_STAGE: &str = ".enzimos-restore-";

const RECEIPT: &str = ".restore-job";

fn stage_identity(dir: &OwnedFd) -> std::io::Result<Value> {
    let path = std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))?;
    let stat = fs::fstat(dir)?;
    Ok(json!([path.into_os_string().into_vec(), stat.st_ino]))
}

fn note_stage(dir: &OwnedFd, tree: &OwnedFd, job: &str) -> std::io::Result<()> {
    let note = json!({"job":job, "dir":stage_identity(dir)?, "tree":stage_identity(tree)?});
    let file = File::from(fs::openat(
        dir,
        RECEIPT,
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY,
        Mode::from_raw_mode(0o600),
    )?);
    serde_json::to_writer(&file, &note)?;
    file.sync_all()
}

// Cloud jobs run one at a time. Only the service can put a temporary tree
// inside its private directory. Pin it before looking below the share.
fn discard_restore_stages(base: &OwnedFd) -> std::io::Result<()> {
    let temporary = |name: &OsStr, prefix: &str| {
        name.to_str()
            .and_then(|n| n.strip_prefix(prefix))
            .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    };
    let root = format!("/proc/self/fd/{}", base.as_raw_fd());
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !temporary(&name, RESTORE_STAGE) {
            continue;
        }
        let Ok(dir) = safe_fs::open_dir_beneath(base, Path::new(&name)) else {
            continue;
        };
        let info = fs::fstat(&dir)?;
        if info.st_uid != rustix::process::geteuid().as_raw() || info.st_mode & 0o777 != 0o700 {
            continue;
        }
        let Ok(file) = safe_fs::open_file_beneath(&dir, Path::new(RECEIPT)) else {
            continue;
        };
        let record = fs::fstat(&file)?;
        if record.st_uid != info.st_uid || record.st_mode & 0o077 != 0 || record.st_nlink != 1 {
            continue;
        }
        let Ok(note) = serde_json::from_reader::<_, Value>(file.take(32768)) else {
            continue;
        };
        if !note["job"].as_str().is_some_and(|id| !id.is_empty())
            || note["dir"] != stage_identity(&dir)?
        {
            continue;
        }
        let mut children = std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?
            .filter(|entry| !entry.as_ref().is_ok_and(|e| e.file_name() == RECEIPT));
        if let Some(child) = children.next().transpose()? {
            if children.next().is_some()
                || !temporary(&child.file_name(), ".tmp")
                || !child.file_type()?.is_dir()
            {
                continue;
            }
            let tree = safe_fs::open_dir_beneath(&dir, Path::new(&child.file_name()))?;
            if note["tree"] != stage_identity(&tree)? {
                continue;
            }
            std::fs::remove_dir_all(child.path())?;
        }
        if fs::statat(base, &name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|st| st.st_dev == info.st_dev && st.st_ino == info.st_ino)
        {
            fs::unlinkat(&dir, RECEIPT, AtFlags::empty())?;
            std::fs::remove_dir(entry.path())?;
        }
    }
    Ok(())
}

fn restore_folder(
    job: &Job,
    cmd: Command,
    root: &Path,
    array: Option<&storage::state::ManagedPool>,
    name: &str,
    expected: Inventory,
) -> Result<Value> {
    if name.trim().is_empty() || name.contains('/') || !directory(&format!("/{name}")) {
        return Err(FOLDER_DEST);
    }
    let base = safe_fs::open_dir(root).map_err(|_| FOLDER_DEST)?;
    discard_restore_stages(&base).map_err(|_| DEST)?;
    vacant(&base, name.as_ref())?;
    let owner = fs::fstat(&base).map_err(|_| DEST)?;
    // Keep the entire tree private until restic exits successfully. Pin the
    // staging directory so renaming it cannot redirect extraction or cleanup.
    let outer = tempfile::Builder::new()
        .prefix(RESTORE_STAGE)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(format!("/proc/self/fd/{}", base.as_raw_fd()))
        .map_err(|_| DEST)?
        .keep();
    let result = (|| {
        let private = fs::open(
            &outer,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| DEST)?;
        let info = fs::fstat(&private).map_err(|_| DEST)?;
        if info.st_uid != rustix::process::geteuid().as_raw() || info.st_mode & 0o077 != 0 {
            return Err(DEST);
        }
        let tree = tempfile::tempdir_in(format!("/proc/self/fd/{}", private.as_raw_fd()))
            .map_err(|_| DEST)?;
        let staged = fs::open(
            tree.path(),
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| DEST)?;
        note_stage(&private, &staged, &job.id).map_err(|_| DEST)?;
        execute(
            job,
            cmd,
            "restore",
            Some(Output::Folder(
                &staged,
                owner.st_uid,
                owner.st_gid,
                expected,
            )),
        )?;
        safe_fs::own(&staged, owner.st_uid, owner.st_gid, 0o770).map_err(|_| DEST)?;
        storage::settle(array, root).map_err(|_| DEST)?;
        job.check()?;
        fs::renameat_with(
            &private,
            tree.path().file_name().ok_or(DEST)?,
            &base,
            name,
            fs::RenameFlags::NOREPLACE,
        )
        .map_err(|e| taken_or(e, FOLDER_DEST))?;
        storage::settle(array, root).map_err(|_| DEST)?;
        Ok(json!({"restored":root.join(name)}))
    })();
    let _ = discard_restore_stages(&base);
    result
}

fn finish_smart_restore(
    job: &Job,
    path: PathBuf,
    result: std::result::Result<Result<()>, crate::operation::Refusal>,
) -> Result<Value> {
    // A cancel during directory sync or writer completion cannot undo the link.
    let error = match result {
        Ok(Ok(())) => return Ok(json!({"restored":path})),
        Ok(Err(error)) => error,
        Err(refusal) => smart_error(refusal),
    };
    job.check()?;
    Err(error)
}

fn restore(job: &Job, r: &Request, dir: &Path, sources: &[Source]) -> Result<Value> {
    let path = Path::new(&r.path);
    let parent = path.parent().and_then(Path::to_str).ok_or(INVALID)?;
    let listing = listing(job, &r.plan, dir, &r.snapshot, parent, Some(path))?;
    let item = listing
        .rows
        .into_iter()
        .find(|row| row["path"] == r.path && row["type"] == if r.folder { "dir" } else { "file" })
        .ok_or(INVALID)?;
    if r.folder {
        let source = sources
            .iter()
            .find(|s| {
                s.writable
                    && s.id == r.destination
                    && (s.id.starts_with("share:") || s.smart.is_some())
            })
            .ok_or(FOLDER_DEST)?;
        if r.name.trim().is_empty() || r.name.contains('/') || !directory(&format!("/{}", r.name)) {
            return Err(FOLDER_DEST);
        }
        let mut inventory = Inventory::default();
        inventory.excluded = listing
            .bins
            .iter()
            .filter_map(|bin| bin.strip_prefix(path).ok().map(Path::to_owned))
            .collect();
        let mut list = repository(&r.plan, dir)?;
        list.args(["--json", "ls", "--recursive", &r.snapshot, &r.path]);
        execute(
            job,
            list,
            "Checking snapshot",
            Some(Output::Inventory(
                path,
                &mut inventory,
                source.smart.is_some(),
            )),
        )?;
        let mut cmd = repository(&r.plan, dir)?;
        cmd.args(["dump", &format!("{}:{}", r.snapshot, r.path), "/"]);
        if let Some(folder) = &source.smart {
            let root = safe_fs::open_dir(&source.path).map_err(|_| FOLDER_DEST)?;
            smart_tree::check_space(&root, job.total.load(Relaxed))?;
            let target = crate::files::smart_file::Target {
                folder,
                uid: &r.uid,
                account: &r.account,
                root: source.path.to_str().ok_or(FOLDER_DEST)?,
                relative: &r.name,
                cancelled: job.cancel.clone(),
            };
            let result = target.restore_folder(|sink| {
                execute(
                    job,
                    cmd,
                    "restore",
                    Some(Output::SmartFolder(sink, inventory)),
                )
                .map(drop)
            });
            return finish_smart_restore(job, source.path.join(&r.name), result);
        }
        let array = source.array.as_ref();
        return restore_folder(job, cmd, &source.path, array, &r.name, inventory);
    }
    // Older listings can omit the date. Never substitute the time of the backup.
    let modified = item["mtime"].as_str().and_then(|date| {
        time::OffsetDateTime::parse(date, &time::format_description::well_known::Rfc3339)
            .ok()
            .map(SystemTime::from)
    });
    let size = item["size"].as_u64().unwrap_or(0);
    job.total.store(size, Relaxed);
    let (source, rel) = if r.destination == "original" {
        sources
            .iter()
            .filter(|s| s.writable)
            .find_map(|s| path.strip_prefix(&s.path).ok().map(|rel| (s, rel)))
            .ok_or(DEST)?
    } else {
        let source = sources
            .iter()
            .find(|s| {
                s.writable
                    && s.id == r.destination
                    && (s.id.starts_with("share:") || s.smart.is_some())
            })
            .ok_or(DEST)?;
        if !directory(&format!("/{}", r.name)) {
            return Err(DEST);
        }
        if source.path.join(&r.name) == path {
            return Err("Choose Original location explicitly to restore to this path.");
        }
        (source, Path::new(&r.name))
    };
    let root = &source.path;
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args(["dump", &r.snapshot, &r.path]);
    if let Some(folder) = &source.smart {
        let target = crate::files::smart_file::Target {
            folder,
            uid: &r.uid,
            account: &r.account,
            root: root.to_str().ok_or(DEST)?,
            relative: rel.to_str().ok_or(DEST)?,
            cancelled: job.cancel.clone(),
        };
        let result = target.restore(modified, |sink| {
            execute(job, cmd, "restore", Some(Output::Smart(sink)))?;
            job.check()
        });
        return finish_smart_restore(job, root.join(rel), result);
    }
    let name = rel.file_name().ok_or(DEST)?;
    let base = safe_fs::open_dir(root).map_err(|_| DEST)?;
    let folder = safe_fs::ensure_dirs(&base, rel.parent().ok_or(DEST)?, 0o770).map_err(|_| DEST)?;
    vacant(&folder, name)?;
    let info = fs::fstat(&folder).map_err(|_| DEST)?;
    let fd = fs::openat(
        &folder,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|e| destination_error(e.into()))?;
    let mut out = File::from(fd);
    execute(job, cmd, "restore", Some(Output::File(&mut out)))?;
    if job.bytes.load(Relaxed) != size {
        return Err(FAILED);
    }
    if let Some(date) = modified {
        out.set_modified(date).map_err(|_| DEST)?;
    }
    let fd = out.into();
    safe_fs::own(&fd, info.st_uid, info.st_gid, 0o660).map_err(destination_error)?;
    fs::fsync(&fd).map_err(|e| destination_error(e.into()))?;
    job.check()?;
    fs::linkat(&fd, "", &folder, name, AtFlags::EMPTY_PATH).map_err(|e| taken_or(e, DEST))?;
    fs::fsync(&folder).map_err(|_| DEST)?;
    Ok(json!({"restored":root.join(rel)}))
}

// Backups started by hand have a group of their own, so that they never push out a night. Group
// by logical sources, not restic paths. The encrypted settings file lives in a different
// temporary directory on every run. Restrict forget to this exact selection so older selections
// and untagged legacy snapshots cannot lose their last recovery point.
fn retention_tags(sources: &[String], manual: bool) -> String {
    use sha2::{Digest, Sha256};
    let mut ids: Vec<_> = sources.iter().collect();
    ids.sort_unstable();
    ids.dedup();
    let mut hash = Sha256::new();
    for id in ids {
        hash.update((id.len() as u64).to_be_bytes());
        hash.update(id.as_bytes());
    }
    format!(
        "{TAG},{}-{}",
        if manual { "manual" } else { "sources" },
        data_encoding::HEXLOWER.encode(&hash.finalize())
    )
}

/// Starts the names of the folders jobs work in.
const TEMPORARY: &str = "enzimos-cloud-";

pub fn clean_up() {
    let left = std::fs::read_dir("/run").into_iter().flatten().flatten();
    for entry in left.filter(|e| e.file_name().to_string_lossy().starts_with(TEMPORARY)) {
        if let Err(e) = std::fs::remove_dir_all(entry.path()) {
            tracing::warn!(%e, "a folder of an interrupted backup is left over");
        }
    }
}

/// Removes the hidden snapshots of runs that were killed. No run can start
/// meanwhile, and one that is running has removed them already.
pub fn clean_up_snapshots(apps: &Apps, vms: &Vms) {
    let active = ACTIVE.lock().unwrap();
    if active.is_some() {
        return;
    }
    crate::vms::jobs::remove_snapshots(vms, names::OFFSITE_SNAPSHOT);
    let own = crate::apps::custom::saved().unwrap_or_default();
    let datasets = (apps.installed().into_iter())
        .map(|(a, _)| (a.pool, a.dataset))
        .chain(own.into_iter().map(|a| (a.pool, a.dataset)));
    let pools = apps.storage.workloads().pools;
    for (pool, dataset) in datasets {
        if let Some(pool) = pools.iter().find(|p| p.name == pool) {
            storage::snapshots::Frozen::clear(pool.kind, &dataset);
        }
    }
}

/// How long locks must stay the same to count as left over. Restic replaces
/// its own every five minutes while it works.
const LOCK_PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 11 * 60 });

/// Work that was cut off when its place went away leaves a lock there, which
/// would keep out everything that follows. Restic tells them apart by clock and
/// by the name of the computer, and two can have the same.
fn past_locks<T>(job: &Job, p: &Plan, dir: &Path, work: impl Fn() -> Result<T>) -> Result<T> {
    match work() {
        Err(LOCKED) => {}
        done => return done,
    }
    let locks = || -> Result<Vec<String>> {
        let mut list = repository(p, dir)?;
        list.args(["list", "locks", "--no-lock"]);
        let found = execute(job, list, "browse", None)?;
        let found = String::from_utf8_lossy(&found);
        Ok(found.lines().map(str::to_owned).collect())
    };
    let before = locks()?;
    *job.phase.lock().unwrap() = "locked".into();
    // Nothing else waits meanwhile: pools can go and disks can sleep.
    let homes = std::mem::take(&mut *job.homes.lock().unwrap());
    *job.held.lock().unwrap() = None;
    let end = Instant::now() + LOCK_PATIENCE;
    while Instant::now() < end {
        job.check()?;
        std::thread::sleep(Duration::from_millis(500));
    }
    *job.homes.lock().unwrap() = homes;
    if let Some(state) = job.storage.get() {
        let (folder, _) = hold_destination(state, &p.endpoint)?;
        *job.held.lock().unwrap() = Some(folder);
    }
    if locks()?.iter().any(|lock| !before.contains(lock)) {
        return Err(IN_USE);
    }
    let mut unlock = repository(p, dir)?;
    unlock.arg("unlock");
    execute(job, unlock, "reconnecting", None)?;
    work()
}

pub(crate) fn mount_root(folder: &impl std::os::fd::AsFd) -> bool {
    use rustix::fs::{AtFlags, StatxAttributes, StatxFlags, statx};
    statx(folder, c"", AtFlags::EMPTY_PATH, StatxFlags::BASIC_STATS)
        .is_ok_and(|s| s.stx_attributes.contains(StatxAttributes::MOUNT_ROOT))
}

fn run(
    job: &Job,
    action: &str,
    p: &Plan,
    work: impl FnOnce(&Path) -> Result<Value>,
) -> Result<Value> {
    let tmp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .prefix(TEMPORARY)
        .tempdir_in("/run")
        .map_err(|_| FAILED)?;
    let dir = tmp.path();
    let res = match action {
        // Before anything is prepared or stopped for it. The rest answers at
        // once, as somebody looks at it.
        "backup" | "check" | "contents" | "bring" | "try" => past_locks(job, p, dir, || {
            let mut ask = repository(p, dir)?;
            ask.args(["cat", "config"]);
            execute(job, ask, "starting", None)
        }),
        _ => Ok(Vec::new()),
    };
    let res = res.and_then(|_| work(dir));
    if matches!(p.kind.as_str(), "gdrive" | "onedrive" | "dropbox")
        && let Some(updated) = read_refreshed_rclone_token(dir, &p.secret)
    {
        *job.refreshed_token.lock().unwrap() = Some(updated);
    }
    res
}

// Only inside the backup worker's mount namespace. The kernel can't bind a
// folder that was opened in another one, so it is opened again here. `pinned`
// proves that it is the same, even if the share opened while the job started.
fn show_closed(at: &Path, path: &Path, pinned: &OwnedFd) -> std::io::Result<()> {
    use nix::mount::{MsFlags, mount};
    let root = Path::new("/srv");
    let pools = Path::new(storage::POOL_ROOT);
    let rel = pools
        .strip_prefix(root)
        .map_err(std::io::Error::other)?
        .join(at.strip_prefix(pools).map_err(std::io::Error::other)?);
    let identity = |f: &OwnedFd| fs::fstat(f).map(|s| (s.st_dev, s.st_ino));
    let same = |f: &OwnedFd| match identity(f)? == identity(pinned)? {
        true => Ok(()),
        false => Err(std::io::Error::other("folder changed")),
    };
    let source = safe_fs::open_dir(path)?;
    same(&source)?;
    if let Err(e) = storage::smart_pools::readiness::keep_empty(at) {
        tracing::warn!(at = %at.display(), %e, "mountpoint not protected");
    }
    // Shared since the job started.
    if safe_fs::open_dir(at).is_ok_and(|f| same(&f).is_ok()) {
        return Ok(());
    }
    let target = safe_fs::ensure_dirs(&safe_fs::open_dir(root)?, &rel, 0o755)?;
    let fd = |f: &OwnedFd| format!("/proc/self/fd/{}", f.as_raw_fd());
    mount(
        Some(fd(&source).as_str()),
        fd(&target).as_str(),
        None::<&str>,
        MsFlags::MS_BIND,
        None::<&str>,
    )?;
    same(&safe_fs::open_dir(at)?)
}

/// Copies app data and VMs from snapshots, as one moment of something that keeps running. They
/// appear in place of the live data, for this copy only, so that paths in the backup stay the
/// same. Returns what could not be shown, which `backup` leaves out.
fn copy_frozen<'a>(
    job: &Job,
    frozen: &[(&'a String, storage::snapshots::Frozen)],
    machines: &[(&'a String, vm::Frozen)],
    closed: &[(&'a String, &Path, &Path, &OwnedFd)],
    backup: impl FnOnce(&[&'a String]) -> Result<Command> + Send,
) -> Result<Vec<&'a String>> {
    use nix::{mount, sched};
    if frozen.is_empty() && machines.is_empty() && closed.is_empty() {
        execute(job, backup(&[])?, "backup", None)?;
        return Ok(Vec::new());
    }
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                sched::unshare(sched::CloneFlags::CLONE_NEWNS).map_err(|_| FAILED)?;
                // Pools that are unmounted meanwhile must go here too.
                let flags = mount::MsFlags::MS_REC | mount::MsFlags::MS_SLAVE;
                let none = None::<&str>;
                mount::mount(none, "/", none, flags, none).map_err(|_| FAILED)?;
                let mut lost = Vec::new();
                for &(id, at, path, pinned) in closed {
                    if let Err(e) = show_closed(at, path, pinned) {
                        tracing::error!(%id, %e, "Smart folder unavailable for backup");
                        lost.push(id);
                    }
                }
                for (id, snapshot) in frozen {
                    if let Err(e) = snapshot.cover() {
                        tracing::error!(%id, %e, "off-site backup");
                        lost.push(*id);
                    }
                }
                let mut disks = Vec::new();
                for (id, machine) in machines {
                    match machine.cover() {
                        Ok(shown) => disks.push(shown),
                        Err(e) => {
                            tracing::error!(%id, %e, "off-site backup");
                            lost.push(*id);
                        }
                    }
                }
                execute(job, backup(&lost)?, "backup", None)?;
                Ok(lost)
            })
            .join()
            .map_err(|_| FAILED)?
    })
}

fn run_in_dir(job: &Job, r: &Request, sources: &[Source], vms: &Vms, dir: &Path) -> Result<Value> {
    let p = &r.plan;
    let mut cmd = repository(p, dir)?;
    match r.action.as_str() {
        "init" | "connect" | "check" | "update-credentials" => {
            match r.action.as_str() {
                "connect" | "update-credentials" => cmd.args(["cat", "config"]),
                "check" => &mut cmd,
                _ => cmd.arg("init"),
            };
            let done = match r.action.as_str() {
                "check" => past_locks(job, p, dir, || {
                    let mut check = repository(p, dir)?;
                    check.args(["check", "--read-data"]);
                    execute(job, check, "check", None)
                }),
                _ => execute(job, cmd, &r.action, None),
            };
            if done == Err(DAMAGED) {
                still_there(job, p, dir, "check")?;
            }
            done?;
        }
        "backup" => {
            if p.sources.is_empty() {
                return Err(INVALID);
            }
            crate::vms::jobs::remove_snapshots(vms, names::OFFSITE_SNAPSHOT);
            // Pin selected roots while restic walks them. A disappeared
            // mount must not turn an empty directory into the last backup.
            let (mut saved, mut missed) = (Vec::new(), Vec::new());
            let contents = String::from(bring::CONTENTS);
            let (mut paths, mut pinned) = (Vec::<(&String, PathBuf)>::new(), Vec::new());
            let (mut frozen, mut machines) = (Vec::new(), Vec::new());
            let (mut partly, mut locked) = (Vec::new(), Vec::new());
            for id in &p.sources {
                if id == "config" {
                    if r.config.is_empty() {
                        missed.push(id);
                        continue;
                    }
                    let data = data_encoding::BASE64
                        .decode(r.config.as_bytes())
                        .map_err(|_| INVALID)?;
                    if !data.starts_with(b"ENZSCFG1") {
                        return Err(INVALID);
                    }
                    if let Err(error) = std::fs::write(dir.join(CONFIG), data) {
                        tracing::warn!(%error, "settings unavailable for backup");
                        let _ = std::fs::remove_file(dir.join(CONFIG));
                        missed.push(id);
                        continue;
                    }
                    paths.push((id, CONFIG.into()));
                } else {
                    let found = sources.iter().find(|s| s.id == *id);
                    if let Some(mount) = found.and_then(Source::on_loan)
                        && let Ok(reading) = storage::smart_pools::backup::hold(mount)
                    {
                        job.readings.lock().unwrap().push(reading);
                    }
                    let open = |s: &Source| {
                        let fd = safe_fs::open_dir(&s.path).ok()?;
                        // One that is closed leaves an empty folder there.
                        let shared = s.smart.is_some() && s.home.is_none();
                        (!shared || mount_root(&fd)).then_some(fd)
                    };
                    let Some((source, fd)) = found.and_then(|s| Some((s, open(s)?))) else {
                        match r.resting.contains(id) {
                            true => locked.push(id),
                            false => missed.push(id),
                        }
                        continue;
                    };
                    if let Some((kind, dataset)) = &source.live {
                        let take = || storage::snapshots::Frozen::take(*kind, dataset);
                        let pool = dataset.split('/').next().unwrap_or_default();
                        let (snapshot, runs) = match &source.stop {
                            Some(apps) => crate::apps::backup::hold_still(apps, id, pool, take),
                            None => (take(), true),
                        };
                        if !runs {
                            job.stopped.lock().unwrap().push(source.label().into());
                        }
                        match snapshot {
                            Ok(snapshot) => frozen.push((id, snapshot)),
                            Err(e) => {
                                tracing::error!(%e, "off-site backup");
                                missed.push(id);
                                continue;
                            }
                        }
                    }
                    if let Some(name) = id.strip_prefix("vm:") {
                        let stage = dir.join(format!("vm-{}", machines.len()));
                        match vm::Frozen::take(vms, name, stage) {
                            Ok(machine) => {
                                paths.extend(machine.files().into_iter().map(|f| (id, f)));
                                if machine.has_physical() {
                                    partly.push(id);
                                }
                                machines.push((id, machine));
                            }
                            Err(e) => {
                                tracing::error!(%e, "off-site backup");
                                missed.push(id);
                                continue;
                            }
                        }
                    } else {
                        paths.push((id, source.backup_path().to_owned()));
                    }
                    pinned.push((id, source, fd));
                }
                saved.push(id.clone());
            }
            if saved.is_empty() {
                return Err(NOTHING);
            }
            let list = bring::describe(r, sources).to_string();
            std::fs::write(dir.join(bring::CONTENTS), list).map_err(|_| FAILED)?;
            paths.push((&contents, bring::CONTENTS.into()));
            // A run that missed something counts only among runs that saved
            // exactly the same, so it can't push out copies of the rest.
            let closed: Vec<_> = pinned
                .iter()
                .filter_map(|(id, s, fd)| {
                    Some((*id, s.published.as_deref()?, s.path.as_path(), fd))
                })
                .collect();
            let lost = copy_frozen(job, &frozen, &machines, &closed, |lost| {
                saved.retain(|id| !lost.contains(&id));
                paths.retain(|(id, _)| !lost.contains(id));
                if saved.is_empty() {
                    return Err(NOTHING);
                }
                // Marks of what is in it come once it is known to be whole.
                let tags = match p.all {
                    true => everything::tags(&[]),
                    false => retention_tags(&saved, r.manual),
                };
                cmd.args([
                    "--json",
                    "backup",
                    "--one-file-system",
                    // The settings file is somewhere else every time. Going by
                    // paths would find no earlier copy and read everything again.
                    "--group-by",
                    if p.all { "host" } else { "host,tags" },
                    "--tag",
                    &tags,
                    "--host",
                    &p.series,
                ]);
                // Match only the bin at a source root, not similarly named user folders.
                for (id, root) in &paths {
                    if !file_source(id)
                        || !crate::files::deleted::has_bin(
                            &safe_fs::open_dir(root).map_err(|_| FAILED)?,
                        )
                        .map_err(|_| FAILED)?
                    {
                        continue;
                    }
                    let mut pattern = String::new();
                    for c in root
                        .join(crate::files::DELETED_BIN)
                        .to_str()
                        .ok_or(INVALID)?
                        .chars()
                    {
                        if matches!(c, '*' | '?' | '[' | '\\') {
                            pattern.push('\\');
                        }
                        pattern.push(c);
                    }
                    cmd.arg("--exclude").arg(pattern);
                }
                cmd.arg("--");
                cmd.args(paths.into_iter().map(|(_, path)| path));
                Ok(cmd)
            })?;
            drop((frozen, machines));
            pinned.retain(|(id, ..)| !lost.contains(id));
            missed.extend(lost);
            let tags = retention_tags(&saved, r.manual);
            let same = |path: &Path, fd| {
                let (before, now) = (fs::fstat(fd).ok()?, safe_fs::open_dir(path).ok()?);
                let after = fs::fstat(now).ok()?;
                Some((before.st_dev, before.st_ino) == (after.st_dev, after.st_ino))
            };
            let before = missed.len();
            for (id, source, fd) in pinned {
                let whole = source.array.as_ref().is_none_or(storage::array::whole);
                if !whole || same(&source.path, fd) != Some(true) {
                    missed.push(id);
                }
            }
            let name = |id: &str| {
                let found = sources.iter().find(|s| s.id == id).map(Source::label);
                found.or_else(|| r.names.get(id).map(String::as_str))
            };
            job.readings.lock().unwrap().clear();
            saved.retain(|id| !missed.contains(&id));
            let mut result = json!({
                "missed": missed,
                "locked": locked,
                "partly": partly.iter().filter(|id| !missed.contains(id)).collect::<Vec<_>>(),
                "saved": saved,
                "names": p.sources.iter().filter_map(|id| Some((id.as_str(), name(id)?))).collect::<HashMap<_, _>>(),
            });
            let changed = missed.len() > before;
            // Something that went away while it was copied is still in here, but
            // it must not count as saved.
            let id = job.snapshot.lock().unwrap().clone().ok_or(FAILED)?;
            let marks = match (p.all, changed) {
                (true, _) => everything::tags(&saved),
                (false, true) => TAG.into(),
                (false, false) => everything::marked(&format!("{tags},{WHOLE}"), &saved),
            };
            let marked = past_locks(job, p, dir, || {
                let mut tag = repository(p, dir)?;
                tag.args(["tag", "--set", &marks, &id]);
                execute(job, tag, "retention", None)?;
                // Tagging can succeed without changing a snapshot. A rewrite
                // gives it a new ID and records the original one.
                let mut check = repository(p, dir)?;
                check.args(["--json", "snapshots", "--host", &p.series, "--tag", &marks]);
                let copies: Vec<Value> =
                    serde_json::from_slice(&execute(job, check, "thinning", None)?)
                        .map_err(|_| FAILED)?;
                copies
                    .iter()
                    .any(|copy| copy["id"] == id || copy["original"] == id)
                    .then_some(())
                    .ok_or(FAILED)
            });
            // Without the marks, restore cannot find the saved definitions.
            marked?;
            if changed {
                return Ok(result);
            }
            let held = |o: &everything::Owed| {
                let whole = |s: &&Source| saved.contains(&s.id) && !partly.contains(&&s.id);
                let mut saved = sources.iter().filter(whole);
                saved.any(|s| bring::came_back(&s.path, &o.run, &o.item))
            };
            let owes = || everything::pin(job, p, dir, &r.owed, &held);
            let settled = match r.owed.is_empty() {
                true => Ok(Vec::new()),
                false => past_locks(job, p, dir, owes),
            };
            result["settled"] = json!(settled.as_deref().unwrap_or_default());
            let clean = || -> Result<()> {
                settled.as_ref().map_err(|e| *e)?;
                let mut list = repository(p, dir)?;
                let tag = if p.all { ALL_TAG } else { &tags };
                list.args(["--json", "snapshots", "--host", &p.series, "--tag", tag]);
                let copies: Vec<Value> =
                    serde_json::from_slice(&execute(job, list, "thinning", None)?)
                        .map_err(|_| FAILED)?;
                let gone = if p.all {
                    let aged = |tags: &[String]| -> Result<Vec<String>> {
                        let mut forget = repository(p, dir)?;
                        forget.args(["forget", "--host", &p.series]);
                        for tag in tags {
                            forget.args(["--tag", tag]);
                        }
                        forget.args(everything::KEEP);
                        let groups =
                            serde_json::from_slice(&execute(job, forget, "thinning", None)?);
                        let gone = groups.ok().and_then(|g| everything::expendable(&g));
                        gone.ok_or(FAILED)
                    };
                    // One that broke off must not take the place of another.
                    let marks = everything::marks(&copies);
                    if marks.is_empty() {
                        return Ok(());
                    }
                    let both = |mark| format!("{ALL_TAG},{mark}");
                    let mut gone = aged(&marks.into_iter().map(both).collect::<Vec<_>>())?;
                    let broken = everything::broken_off(&copies);
                    let old = aged(&[ALL_TAG.into()])?.into_iter();
                    gone.extend(old.filter(|id| broken.contains(id.as_str())));
                    gone
                } else {
                    everything::outdated(&copies, p.keep).ok_or(FAILED)?
                };
                if !gone.is_empty() {
                    let mut forget = repository(p, dir)?;
                    forget.args(["forget", "--prune", "--"]).args(gone);
                    execute(job, forget, "retention", None)?;
                }
                Ok(())
            };
            let cleaned = past_locks(job, p, dir, clean);
            job.check()?;
            result["uncleaned"] = json!(cleaned.is_err());
            probe_size(job, p, dir);
            return Ok(result);
        }
        "snapshots" => {
            cmd.args(["--json", "snapshots", "--tag", TAG]);
            let rows: Vec<Value> = serde_json::from_slice(&execute(job, cmd, "snapshots", None)?)
                .map_err(|_| FAILED)?;
            return Ok(Value::Array(
                rows.into_iter()
                    .rev()
                    .map(|v| json!({"id":v["id"],"time":v["time"],"host":v["hostname"],"kept":everything::kept_for(&v)}))
                    .collect(),
            ));
        }
        "browse" => {
            return Ok(Value::Array(
                listing(job, p, dir, &r.snapshot, &r.path, None)?.rows,
            ));
        }
        "restore" => return restore(job, r, dir, sources),
        "try" => return tryout::run(job, r, dir, sources),
        "contents" => return bring::contents(job, r, dir),
        "bring" => {
            if let Some(place) = bring::app_home(job, r, dir, &vms.storage)? {
                return Ok(place);
            }
            return if r.item.starts_with("vm:") {
                bring_vm::bring(job, r, dir, vms)
            } else {
                bring::bring(job, r, dir, vms)
            };
        }
        _ => return Err(INVALID),
    }
    if r.action != "update-credentials" {
        probe_size(job, p, dir);
    }
    Ok(Value::Null)
}

/// A failed size probe must not turn a committed backup into a failure.
fn probe_size(job: &Job, p: &Plan, dir: &Path) {
    if let Ok(mut stats) = repository(p, dir) {
        stats.args(["--json", "stats", "--mode", "raw-data"]);
        if let Ok(bytes) = execute(job, stats, "stats", None)
            && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
        {
            *job.repository_bytes.lock().unwrap() = v["total_size"].as_u64();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn restic_failures_are_named_without_its_output() {
        for (code, output, expected) in [
            (
                1,
                "subprocess ssh: u@198.51.100.7: Permission denied (publickey).\nFatal: unable to open repository at sftp://u@198.51.100.7:22/x: unexpected EOF",
                KEY,
            ),
            (
                1,
                "subprocess ssh: ssh: connect to host 198.51.100.7 port 22: Connection refused",
                UNREACHABLE,
            ),
            (
                1,
                "Load(<key/1>) returned error, retrying: connection reset\nFatal: write /x: no space left on device",
                NO_SPACE,
            ),
            (1, "Fatal: open /x/keys: permission denied", NOT_ALLOWED),
            (
                1,
                "rclone: signal: killed\nFatal: unexpected EOF",
                NO_MEMORY,
            ),
            (3, "error: open /home/a: permission denied", UNREADABLE),
            (12, "", PASSWORD),
            (1, "Fatal: repository contains errors", DAMAGED),
            (1, "Fatal: something at https://key@host", FAILED),
        ] {
            assert_eq!(reason(Some(code), output), expected, "{output}");
        }
    }

    use super::*;

    fn go(job: &Job, r: &Request, sources: &[Source], vms: &Vms) -> Result<Value> {
        let work = |dir: &Path| run_in_dir(job, r, sources, vms, dir);
        run(job, &r.action, &r.plan, work)
    }

    fn example() -> Plan {
        Plan {
            kind: "s3".into(),
            access: "backupowner".into(),
            secret: "backup-fixture-password".into(),
            password: "fixture repository password".into(),
            series: "server-one".into(),
            endpoint: "https://10.27.0.2:9000/bucket/archive".into(),
            region: "us-east-1".into(),
            keep: 1,
            sources: vec!["share:Docs".into(), "config".into()],
            ..Plan::default()
        }
    }
    fn archive_command(path: &Path) -> Command {
        let mut cmd = Command::new("cat");
        cmd.arg(path).stdout(Stdio::piped()).process_group(0);
        cmd
    }

    fn a_copy_stops_when_its_pool_needs_the_disks() {
        use storage::smart_pools::backup::{Reading, hold};
        let job = Job::default();
        let folder = json!({"id":"a","name":"docs","area":"b","subvolume_id":256,"subvolume_uuid":"c","grants":[]});
        let shared = Source {
            path: "/proc".into(),
            smart: Some(serde_json::from_value(folder).unwrap()),
            ..Source::default()
        };
        let reading = hold(shared.on_loan().unwrap()).unwrap();
        job.readings.lock().unwrap().push(reading);
        let mut cmd = Command::new("sleep");
        cmd.arg("60").stdout(Stdio::piped()).process_group(0);
        std::thread::scope(|s| {
            let copy = s.spawn(|| {
                let copied = execute(&job, cmd, "backup", None);
                job.readings.lock().unwrap().clear();
                copied
            });
            std::thread::sleep(Duration::from_millis(300));
            assert!(!copy.is_finished());
            Reading::end("/proc");
            assert_eq!(copy.join().unwrap(), Err(GAVE_WAY));
        });
    }

    #[test]
    fn interrupted_copies_release_disks_and_confine_cleanup() {
        let share = tempfile::tempdir().unwrap();
        let base = safe_fs::open_dir(share.path()).unwrap();
        let stage = tempfile::Builder::new()
            .prefix(RESTORE_STAGE)
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(share.path())
            .unwrap();
        let tree = tempfile::tempdir_in(stage.path()).unwrap();
        let keep = share.path().join(".enzimos-restore-abcdef");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("file"), b"keep").unwrap();
        std::os::unix::fs::symlink(&keep, tree.path().join("link")).unwrap();
        discard_restore_stages(&base).unwrap();
        assert!(tree.path().exists());
        let outer = safe_fs::open_dir(stage.path()).unwrap();
        let inner = safe_fs::open_dir(tree.path()).unwrap();
        note_stage(&outer, &inner, "job").unwrap();
        discard_restore_stages(&base).unwrap();
        assert!(!stage.path().exists() && keep.join("file").exists());
        a_copy_stops_when_its_pool_needs_the_disks();
    }

    #[test]
    fn folder_restore_keeps_names_dates_and_structure_without_merging() {
        let tmp = tempfile::tempdir().unwrap();
        let album = tmp.path().join("album");
        std::fs::create_dir_all(album.join("empty")).unwrap();
        std::fs::write(album.join("photo"), b"image").unwrap();
        let archive = tmp.path().join("backup.tar");
        let mut tar = tar::Builder::new(File::create(&archive).unwrap());
        tar.append_dir_all("album", &album).unwrap();
        tar.finish().unwrap();
        let job = Job::default();
        let recover = |name| {
            restore_folder(
                &job,
                archive_command(&archive),
                tmp.path(),
                None,
                name,
                Inventory::from([
                    ("album".into(), Item::Directory),
                    ("album/empty".into(), Item::Directory),
                    ("album/photo".into(), Item::File(5)),
                ]),
            )
        };
        recover("copy").unwrap();
        assert_eq!(job.bytes.load(Relaxed), 5);
        let copy = tmp.path().join("copy/album");
        assert!(copy.join("empty").is_dir());
        assert_eq!(std::fs::read(copy.join("photo")).unwrap(), b"image");
        std::fs::write(copy.join("photo"), b"new").unwrap();
        assert_eq!(recover("copy"), Err(EXISTS));
        assert_eq!(std::fs::read(copy.join("photo")).unwrap(), b"new");
        for bad in ["", ".", "..", "/absolute", "sub/name"] {
            assert_eq!(recover(bad), Err(FOLDER_DEST));
        }
        folders_come_back_with_any_name_and_their_dates();
    }

    fn folders_come_back_with_any_name_and_their_dates() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("backup.tar");
        let mut tar = tar::Builder::new(File::create(&archive).unwrap());
        let long = format!("{}/K\u{e4}se.txt", "long".repeat(40));
        let rights = &b"user::rw-\nuser:20000:rwx\ngroup::---\n"[..];
        for (path, kind, data) in [
            (long.split_once('/').unwrap().0, b'5', ""),
            (&*long, b'0', "cheese"),
        ] {
            tar.append_pax_extensions([("SCHILY.acl.access", rights), ("path", path.as_bytes())])
                .unwrap();
            let mut header = tar::Header::new_ustar();
            header.set_path("short").unwrap();
            header.set_entry_type(tar::EntryType::new(kind));
            header.set_size(data.len() as u64);
            header.set_mtime(1562241600);
            header.set_cksum();
            tar.append(&header, data.as_bytes()).unwrap();
        }
        tar.finish().unwrap();
        let expected = Inventory::from([
            (Path::new(&long).parent().unwrap().into(), Item::Directory),
            ((&long).into(), Item::File(6)),
        ]);
        let cmd = archive_command(&archive);
        restore_folder(&Job::default(), cmd, tmp.path(), None, "copy", expected).unwrap();
        let back = tmp.path().join("copy").join(long);
        assert_eq!(std::fs::read(&back).unwrap(), b"cheese");
        for path in [&*back, back.parent().unwrap()] {
            let date = path.metadata().unwrap().modified().unwrap();
            assert_eq!(date, UNIX_EPOCH + Duration::from_secs(1562241600));
        }
    }

    #[test]
    fn only_files_that_vanished_may_be_missing() {
        let run = |kinds: &[&str]| {
            let mut script = String::new();
            for kind in kinds {
                let line = json!({"message_type":"error","error":{"message":format!("open /a/b: {kind}")},"during":"archival","item":"/a/b"});
                script += &format!("echo '{line}' >&2\n");
            }
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &(script + "exit 3")]);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            execute(&Job::default(), cmd, "backup", None).map(drop)
        };
        let (gone, broken) = ("no such file or directory", "input/output error");
        assert_eq!(run(&[gone, gone]), Ok(()));
        assert_eq!(run(&[broken, gone]), Err(UNREADABLE));
        assert_eq!(run(&[]), Err(UNREADABLE));
    }

    #[test]
    fn incomplete_dumps_and_rejected_trees_never_publish() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("backup.tar");
        let mut tar = tar::Builder::new(File::create(&archive).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        tar.append_data(&mut header, "photo", &b"image"[..])
            .unwrap();
        tar.finish().unwrap();
        let job = Job::default();
        let restore = |extra: &str| {
            let listing = format!(
                r#"{{"message_type":"snapshot"}}
{{"type":"dir","path":"/album"}}
{{"type":"file","path":"/album/photo","size":5}}
{extra}"#
            );
            let mut inventory = Inventory::default();
            read_inventory(
                &job,
                listing.as_bytes(),
                Path::new("/album"),
                &mut inventory,
                false,
            )?;
            restore_folder(
                &job,
                archive_command(&archive),
                tmp.path(),
                None,
                "copy",
                inventory,
            )
        };
        for missing in [
            r#"{"type":"dir","path":"/album/empty"}"#,
            r#"{"type":"file","path":"/album/zero","size":0}"#,
        ] {
            assert_eq!(restore(missing), Err(INCOMPLETE));
            assert!(!tmp.path().join("copy").exists());
        }
        assert_eq!(
            restore(r#"{"type":"fifo","path":"/album/pipe"}"#),
            Err(UNSUPPORTED)
        );
        let wrong_size = Inventory::from([("photo".into(), Item::File(4))]);
        assert_eq!(
            restore_folder(
                &job,
                archive_command(&archive),
                tmp.path(),
                None,
                "copy",
                wrong_size
            ),
            Err(INCOMPLETE)
        );
        assert!(!tmp.path().join("copy").exists());
        rejected_or_incomplete_trees_leave_no_visible_copy();
    }

    fn rejected_or_incomplete_trees_leave_no_visible_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("backup.tar");
        let mut tar = tar::Builder::new(File::create(&archive).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, "link", "../outside").unwrap();
        tar.finish().unwrap();
        let job = Job {
            id: "job".into(),
            ..Job::default()
        };
        let recover = || {
            restore_folder(
                &job,
                archive_command(&archive),
                tmp.path(),
                None,
                "copy",
                Inventory::default(),
            )
        };
        assert_eq!(recover(), Err(UNSUPPORTED));
        std::fs::write(&archive, b"truncated").unwrap();
        assert_eq!(recover(), Err(FAILED));
        job.cancel.store(true, Relaxed);
        assert_eq!(recover(), Err("Cancelled"));
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn backup_paths_and_sftp_hosts_are_restricted() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = example();
        for bad in [
            "http://bucket/path",
            "sftp://host/path",
            "https://u:pw@host/b",
            "https://host/",
            "/etc",
            "rest:https://example/a",
            "https://host/b?credential=abc",
        ] {
            p.endpoint = bad.into();
            assert!(repository(&p, dir.path()).is_err());
        }
        for path in ["../etc", "//bad", "/foo/../x", "/./x", "relative", "/bad/"] {
            assert!(!directory(path));
        }
        assert!(directory("/a/b c"));
        {
            let names = [
                "photos",
                "papers",
                "app-immich",
                "docker",
                "vms",
                "vm-backups",
                "laptops",
            ];
            let state = serde_json::from_value(json!({
                "pools": [{"name": "tank", "kind": "zfs", "layout": "single", "disks": [],
                    "datasets": names.map(|name| format!("tank/{name}"))}],
                "backups": "tank/laptops",
            }));
            assert_eq!(own_folders(&state.unwrap()), ["tank/photos", "tank/papers"]);
        }
        sftp_pins_the_host_and_never_uses_an_arbitrary_command();
    }

    fn sftp_pins_the_host_and_never_uses_an_arbitrary_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = example();
        p.kind = "sftp".into();
        p.endpoint = "sftp://archive.example:2222/backups".into();
        assert!(repository(&p, dir.path()).is_err());
        p.host_key = "ssh-ed25519 test".into();
        let cmd = repository(&p, dir.path()).unwrap();
        assert!(
            cmd.get_args()
                .any(|a| a.to_string_lossy().contains("StrictHostKeyChecking=yes"))
        );
        assert!(
            !cmd.get_args()
                .any(|a| a.to_string_lossy().contains(&p.secret))
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("known_hosts")).unwrap(),
            "[archive.example]:2222 ssh-ed25519 test\n"
        );
        p.host_key = "ssh-mldsa44-ed25519 test".into();
        assert!(repository(&p, dir.path()).is_ok());
        p.host_key = "ssh-dss test".into();
        assert_eq!(repository(&p, dir.path()).unwrap_err(), HOST_KEY_TYPE);
        p.host_key = "ssh-ed25519 test".into();
        p.access = "-oProxyCommand=bad".into();
        assert!(repository(&p, dir.path()).is_err());
    }

    #[test]
    fn retention_is_scoped_to_the_selection_regardless_of_order() {
        let docs = String::from("share:Docs");
        let settings = String::from("config");
        let both = retention_tags(&[docs.clone(), settings.clone()], false);
        assert_eq!(both, retention_tags(&[settings, docs.clone()], false));
        let one = std::slice::from_ref(&docs);
        assert_ne!(both, retention_tags(one, false));
        assert_ne!(retention_tags(one, true), retention_tags(one, false));
    }

    #[test]
    #[ignore = "needs an isolated HTTPS object store and restic"]
    fn minio() {
        let vms = Vms::system(storage::state::StateFiles::system());
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Docs");
        std::fs::create_dir(&path).unwrap();
        let file = path.join("note");
        std::fs::write(&file, b"first").unwrap();
        let photos = root.path().join("Photos");
        std::fs::create_dir(&photos).unwrap();
        let image = photos.join("image");
        std::fs::write(&image, b"only copy").unwrap();
        let sources = [
            Source {
                id: "share:Photos".into(),
                path: photos,
                writable: true,
                ..Source::default()
            },
            Source {
                id: "share:Docs".into(),
                path: path.clone(),
                writable: true,
                ..Source::default()
            },
        ];
        let mut req = Request {
            plan: example(),
            config: data_encoding::BASE64.encode(b"ENZSCFG1fixture"),
            ..Request::default()
        };
        let call = |action: &str, r: &mut Request| {
            r.action = action.into();
            go(&Job::default(), r, &sources, &vms)
        };
        req.plan.sources.push("share:Photos".into());
        call("init", &mut req).unwrap();
        call("connect", &mut req).unwrap();
        req.plan.password.push('x');
        assert!(call("connect", &mut req).is_err());
        req.plan.password.pop();
        eprintln!("PASSWORD_REFUSAL_OK");
        call("backup", &mut req).unwrap();
        let before = call("snapshots", &mut req).unwrap();
        assert_eq!(before.as_array().unwrap().len(), 1);
        let mut payload = vec![0; 4 * 1024 * 1024];
        getrandom::fill(&mut payload).unwrap();
        std::fs::write(&file, &payload).unwrap();
        req.plan.limit = 128;
        req.action = "backup".into();
        let job = Job::default();
        std::thread::scope(|s| {
            let worker = s.spawn(|| go(&job, &req, &sources, &vms));
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(*job.phase.lock().unwrap(), "backup");
            job.cancel.store(true, Relaxed);
            assert_eq!(worker.join().unwrap(), Err("Cancelled"));
        });
        let temp = tempfile::tempdir().unwrap();
        let mut cmd = repository(&req.plan, temp.path()).unwrap();
        let mut child = cmd.arg("backup").arg(&path).spawn().unwrap();
        std::thread::sleep(Duration::from_secs(4));
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        req.plan.limit = 0;
        assert_eq!(before, call("snapshots", &mut req).unwrap());
        call("backup", &mut req).unwrap();
        let mut after = call("snapshots", &mut req).unwrap();
        assert_eq!(after.as_array().unwrap().len(), 1);
        assert_ne!(before, after);
        eprintln!("RETRY_AND_RETENTION_OK");
        let locks = Path::new(&req.plan.endpoint).join("locks");
        if locks.is_dir() {
            let left = || std::fs::read_dir(&locks).unwrap().count();
            req.plan.limit = 128;
            let mut cmd = repository(&req.plan, temp.path()).unwrap();
            let mut child = cmd.args(["check", "--read-data"]).spawn().unwrap();
            std::thread::sleep(Duration::from_secs(4));
            assert!(child.try_wait().unwrap().is_none());
            child.kill().unwrap();
            child.wait().unwrap();
            req.plan.limit = 0;
            assert_eq!(call("snapshots", &mut req), Err(LOCKED));
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(LOCK_PATIENCE / 2);
                    std::fs::write(locks.join("0".repeat(64)), b"").unwrap();
                });
                assert_eq!(call("backup", &mut req), Err(IN_USE));
            });
            std::fs::remove_file(locks.join("0".repeat(64))).unwrap();
            assert_eq!(left(), 1);
            call("backup", &mut req).unwrap();
            assert_eq!(left(), 0);
            after = call("snapshots", &mut req).unwrap();
            assert_eq!(after.as_array().unwrap().len(), 1);
            eprintln!("LEFT_LOCK_OK");
        }
        call("check", &mut req).unwrap();
        req.snapshot = after[0]["id"].as_str().unwrap().into();
        req.path = "/".into();
        assert!(
            call("browse", &mut req)
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["path"] == format!("/{CONFIG}"))
        );
        req.path = file.to_str().unwrap().into();
        req.destination = "original".into();
        std::fs::write(&file, b"existing").unwrap();
        assert_eq!(call("restore", &mut req), Err(EXISTS));
        assert_eq!(std::fs::read(&file).unwrap(), b"existing");
        req.destination = "share:Docs".into();
        req.name = "recovered/note".into();
        call("restore", &mut req).unwrap();
        assert_eq!(std::fs::read(path.join(&req.name)).unwrap(), payload);
        std::os::unix::fs::symlink(root.path(), path.join("link")).unwrap();
        req.name = "link/escape".into();
        assert_eq!(call("restore", &mut req), Err(DEST));
        assert!(!root.path().join("escape").exists());
        std::fs::remove_file(&file).unwrap();
        req.name = "note".into();
        assert!(call("restore", &mut req).is_err());
        assert!(!file.exists());
        req.destination = "original".into();
        call("restore", &mut req).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), payload);
        eprintln!("CHECK_BROWSE_RESTORE_NO_CLOBBER_OK");

        req.plan.sources.retain(|id| id != "share:Photos");
        std::fs::remove_file(&image).unwrap();
        call("backup", &mut req).unwrap();
        let retained = call("snapshots", &mut req).unwrap();
        assert_eq!(retained.as_array().unwrap().len(), 2);
        assert!(
            retained
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == req.snapshot)
        );
        req.path = image.to_str().unwrap().into();
        req.destination = "share:Docs".into();
        req.name = "recovered/image".into();
        call("restore", &mut req).unwrap();
        assert_eq!(std::fs::read(path.join(&req.name)).unwrap(), b"only copy");
        req.folder = true;
        req.path = sources[0].path.to_str().unwrap().into();
        req.name = "album".into();
        call("restore", &mut req).unwrap();
        assert_eq!(
            std::fs::read(path.join("album/image")).unwrap(),
            b"only copy"
        );
        eprintln!("DESELECTED_SOURCE_RECOVERY_OK");

        req.folder = false;
        req.plan.sources.push("share:Photos".into());
        req.action = "backup".into();
        for _ in 0..2 {
            let result = go(&Job::default(), &req, &sources[1..], &vms).unwrap();
            assert_eq!(result["missed"], json!(["share:Photos"]));
        }
        let kept = call("snapshots", &mut req).unwrap();
        assert_eq!(kept.as_array().unwrap().len(), 2);
        assert!(
            kept.as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == req.snapshot)
        );
        req.plan.sources = vec!["share:Photos".into()];
        req.action = "backup".into();
        assert_eq!(go(&Job::default(), &req, &[], &vms), Err(NOTHING));
        eprintln!("MISSING_SOURCE_OK");

        req.plan.sources = vec!["share:Docs".into()];
        call("backup", &mut req).unwrap();
        let nights = call("snapshots", &mut req).unwrap();
        req.manual = true;
        for _ in 0..2 {
            call("backup", &mut req).unwrap();
        }
        let all = call("snapshots", &mut req).unwrap();
        let count = nights.as_array().unwrap().len();
        assert_eq!(all.as_array().unwrap().len(), count + 1);
        assert!(all.as_array().unwrap().contains(&nights[0]));

        assert_eq!(call("init", &mut req), Err(OCCUPIED));
        std::fs::write(sources[0].path.join("image"), b"back").unwrap();
        req.plan.all = true;
        req.plan.sources = vec!["share:Docs".into(), "share:Photos".into()];
        for have in [&sources[..], &sources[1..], &sources[1..]] {
            req.action = "backup".into();
            go(&Job::default(), &req, have, &vms).unwrap();
        }
        let copies = call("snapshots", &mut req).unwrap();
        assert_eq!(copies.as_array().unwrap().len(), count + 1 + 2);

        let kept = |req: &mut Request| {
            let copies = call("snapshots", req).unwrap();
            let mut kept = copies.as_array().unwrap().iter();
            kept.find(|c| c["kept"] == json!(["Photos, all"])).cloned()
        };
        let photos = sources[0].path.as_path();
        for (copy, back, settled) in [
            ("an ID from before other marks", false, true),
            ("", false, false),
            ("", true, true),
        ] {
            if back {
                let stage = bring::stage_name("run", "share:Photos");
                bring::mark(photos, &json!({"stage":stage})).unwrap();
            }
            req.owed = vec![everything::Owed {
                item: "share:Photos".into(),
                name: "Photos, all".into(),
                copy: copy.into(),
                time: copies[1]["time"].clone(),
                run: "run".into(),
            }];
            let done = call("backup", &mut req).unwrap();
            assert_eq!(
                done["settled"].as_array().unwrap().len(),
                usize::from(settled)
            );
            assert_eq!(kept(&mut req).is_some(), !back);
        }
        req.owed.clear();
        eprintln!("KEPT_NOT_BACK_OK");

        req.plan.sources.push("config".into());
        call("backup", &mut req).unwrap();
        let tried = call("try", &mut req).unwrap()["tried"].take();
        assert_eq!(
            (&tried["badCount"], &tried["settings"]),
            (&json!(0), &json!(true))
        );
        assert!(tried["folders"]["good"].as_u64() > Some(1));
        let image = sources[0].path.join("image");
        let at = std::fs::metadata(&image).unwrap().modified().unwrap();
        std::fs::write(&image, b"rots").unwrap();
        let file = File::options().write(true).open(&image).unwrap();
        file.set_modified(at).unwrap();
        let tried = call("try", &mut req).unwrap()["tried"].take();
        assert_eq!(tried["bad"], json!(["Photos: image"]));
        req.again = serde_json::from_value(tried["again"].clone()).unwrap();
        req.again.push("/gone".into());
        let tried = call("try", &mut req).unwrap()["tried"].take();
        assert_eq!(tried["bad"], json!(["/gone", "Photos: image"]));

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o2750)).unwrap();
        std::os::unix::fs::symlink("/etc", path.join("out")).unwrap();
        call("backup", &mut req).unwrap();
        req.action = "backup".into();
        go(&Job::default(), &req, &sources[..1], &vms).unwrap();
        req.snapshot.clear();
        let held = call("contents", &mut req).unwrap();
        let mut items = held["items"].as_array().unwrap().iter();
        let docs = items.find(|i| i["id"] == "share:Docs").unwrap();
        assert_ne!(docs["snapshot"], held["snapshot"]);
        req.snapshot = docs["snapshot"].as_str().unwrap().into();
        req.path = docs["path"].as_str().unwrap().into();
        let stage = root.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        let mark = "trusted.enzimos.restoring";
        rustix::fs::setxattr(&stage, mark, b"run", rustix::fs::XattrFlags::empty()).unwrap();
        for new in [true, false] {
            let dir = tempfile::tempdir_in("/run").unwrap();
            let done = bring::fill(&Job::default(), &req, dir.path(), &stage, new).unwrap();
            assert_eq!(done["badCount"], 0, "{done}");
        }
        assert!(rustix::fs::getxattr(&stage, mark, &mut [0; 8][..]).is_ok());
        let was = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(was(&stage), was(&path));
        assert_eq!(
            std::fs::read(stage.join("note")).unwrap(),
            std::fs::read(path.join("note")).unwrap()
        );
        assert_eq!(
            std::fs::read_link(stage.join("out")).unwrap(),
            Path::new("/etc")
        );
        eprintln!("FOLDER_BROUGHT_BACK_OK");
    }

    #[test]
    fn rclone_and_local_repository_validation() {
        let dir = tempfile::tempdir().unwrap();
        let token = r#"{"access_token":"tok123","token_type":"Bearer","refresh_token":"ref456"}"#;
        for (kind, rclone_type) in [
            ("gdrive", "drive"),
            ("onedrive", "onedrive"),
            ("dropbox", "dropbox"),
        ] {
            let sub = dir.path().join(kind);
            std::fs::create_dir(&sub).unwrap();
            let mut plan = example();
            plan.kind = kind.into();
            plan.endpoint = "Backups/enzim-server".into();
            plan.access = "client-id-1".into();
            plan.host_key = "client-secret-1".into();
            plan.secret = token.into();
            if kind == "onedrive" {
                plan.drive_id = "drv-12345".into();
                plan.drive_type = "personal".into();
            }
            let _cmd = repository(&plan, &sub).expect(kind);
            let conf = std::fs::read_to_string(sub.join("rclone.conf")).unwrap();
            assert!(conf.contains(&format!("type = {rclone_type}\n")));
            assert!(conf.contains(&format!("token = {token}\n")));
            assert!(conf.contains("client_id = client-id-1\n"));
            assert!(conf.contains("client_secret = client-secret-1\n"));
            if kind == "onedrive" {
                assert!(conf.contains("drive_id = drv-12345\n"));
                assert!(conf.contains("drive_type = personal\n"));
            }
            assert_eq!(
                std::fs::metadata(sub.join("rclone.conf"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );

            // Simulate rclone rotating the refresh token mid-job: a second repository()
            // call in the same dir must not overwrite it, and read_refreshed_rclone_token
            // must pick up the new token.
            let rotated =
                r#"{"access_token":"tok999","token_type":"Bearer","refresh_token":"ref999"}"#;
            std::fs::write(
                sub.join("rclone.conf"),
                format!("[remote]\ntype = {rclone_type}\ntoken = {rotated}\n"),
            )
            .unwrap();
            let _cmd2 = repository(&plan, &sub).expect(kind);
            assert_eq!(
                read_refreshed_rclone_token(&sub, token).as_deref(),
                Some(rotated)
            );
            assert_eq!(read_refreshed_rclone_token(&sub, rotated), None);

            let mut bad_token = plan.clone();
            bad_token.secret = format!("{token}\n[evil]\ntype = local");
            assert!(repository(&bad_token, &sub).is_err());

            let mut bad_path = plan.clone();
            bad_path.endpoint = "../escape".into();
            assert!(repository(&bad_path, &sub).is_err());
        }

        let mut local = example();
        local.kind = "local".into();
        local.endpoint = "/srv/enzimos-mounts/usb-backup/server-repo".into();
        local.access.clear();
        local.secret.clear();
        assert!(repository(&local, dir.path()).is_ok());
        let apps = Apps::system(storage::state::StateFiles::new(
            dir.path().join("storage.json"),
            dir.path().join("imports.json"),
        ));
        assert_eq!(
            hold_destination(&apps.storage, &local.endpoint).err(),
            Some(NO_DISK)
        );
        assert_eq!(
            hold_destination(&apps.storage, "/srv/pools/tank/backup").err(),
            Some(NO_POOL)
        );

        local.endpoint = "/srv/mounts/usb-backup/server-repo".into();
        assert!(repository(&local, dir.path()).is_err());

        local.endpoint = "/srv/pools/tank/app-immich".into();
        assert!(repository(&local, dir.path()).is_err());

        local.endpoint = "/etc/shadow".into();
        assert!(repository(&local, dir.path()).is_err());
    }
}
