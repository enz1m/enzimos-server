//! Brings whole folders back, with owners and rights, to a server that lost
//! them. Each is one job that goes on where the last one stopped.
use super::*;
use crate::storage::{POOL_ROOT, run, state::ManagedPool, state::ShareConfig};
use enzimos_server_protocol::{AccessLevel, ShareGroup};
use std::collections::BTreeMap;

pub(super) const CONTENTS: &str = "contents.json";
const NO_COPY: &str = "There is no backup of this server here yet.";
const NO_LIST: &str = "The list of files in this backup is damaged. Choose an earlier night.";
pub(super) const NO_ROOM: &str = "There is not enough free space on this pool.";
const NOT_MADE: &str = "The folder could not be made on this pool.";
const NO_DEFINITION: &str = "This backup doesn't say how to set the app up. Its data is back.";
const APPS_ONLY: &str = "This pool holds only apps and VMs. Choose another pool for folders.";
const NO_APPS: &str = "Apps need a pool of another kind. Choose a ZFS or btrfs pool.";
const NOT_SET_UP: &str = "The app couldn't be set up again. Its data is back.";
const NOT_STARTED: &str =
    "The app didn't start and was stopped. A snapshot keeps its data as it was saved.";
pub(super) const STAGE: &str = ".enzimos-restore-";
/// On a folder that came back, so that one is never brought back twice.
const MARK: &str = "trusted.enzimos.restored";
const STARTED: &str = "trusted.enzimos.restoring";
const UNTOUCHED: &str = "enzimos-as-it-came";
const NAMED: usize = 20;

pub(super) fn describe(r: &Request, sources: &[Source]) -> Value {
    let noted = storage::smart_pools::backup::notes();
    let (mut pools, folders) = noted.unwrap_or_else(|e| {
        tracing::error!(%e, "Smart Pools not described in the backup");
        Default::default()
    });
    if !r.plan.all {
        pools.retain(|pool| {
            r.plan.sources.iter().any(|id| {
                id.strip_prefix("smart:")
                    .and_then(|id| folders.get(id))
                    .is_some_and(|f| f.pool == pool.id)
            })
        });
    }
    let sizes = sizes();
    let state = storage::state::StateFiles::system().durable_checked().ok();
    let item = |id: &String| {
        let source = sources.iter().find(|s| s.id == *id);
        let name = source.map(Source::label);
        let name = name.or_else(|| r.names.get(id).map(String::as_str));
        let place = source.and_then(|s| s.backup_path().strip_prefix(POOL_ROOT).ok());
        let place = place.and_then(Path::to_str);
        let bytes = place.and_then(|place| sizes.get(place));
        // A folder can't come back under a name that is reserved for apps.
        let renamed = place.filter(|_| id.starts_with("folder:"));
        let renamed = renamed.map(|place| place.replacen("/app-", "/kept-", 1));
        let place = renamed.as_deref().or(place);
        let mut item = json!({"id":id,"name":name,"path":source.map(Source::backup_path),"place":place,"bytes":bytes});
        // How to set an app up again. This holds its secrets.
        if let Some(definition) = source.and_then(|s| s.definition.as_ref()) {
            item["definition"] = definition.clone();
        }
        let share = id.strip_prefix("share:").zip(state.as_ref());
        if let Some((share, state)) =
            share.and_then(|(name, s)| Some((s.shares.iter().find(|s| s.name == name)?, s)))
        {
            item["people"] = json!(people(share, &state.groups));
        }
        if let Some(note) = id.strip_prefix("smart:").and_then(|id| folders.get(id)) {
            let pool = pools.iter().find(|p| p.id == note.pool);
            let place = pool.zip(name).map(|(p, name)| format!("{}/{name}", p.name));
            (item["place"], item["smart"]) = (json!(place), json!(note));
        }
        item
    };
    let ids = r.plan.sources.iter().filter(|id| *id != "config");
    let server = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    // The files name this group by its number, which another server can use for something else.
    let group = nix::unistd::Group::from_name(storage::shares::GROUP);
    let group = group.ok().flatten().map(|g| g.gid.as_raw());
    json!({"server":server.trim(),"shareGroup":group,"smartPools":pools,"items":ids.map(item).collect::<Vec<_>>()})
}

/// Who could open a shared folder, for whoever shares it again after it came
/// back. Groups are not in the backup, so their members are named.
fn people(share: &ShareConfig, groups: &[ShareGroup]) -> Vec<Value> {
    let members = groups
        .iter()
        .filter(|g| share.groups.iter().any(|entry| entry.group == g.id))
        .flat_map(|g| &g.members);
    let own = share.access.iter().map(|a| &a.user);
    let named: std::collections::BTreeSet<&String> = own.chain(members).collect();
    let level = |name: &String| storage::access::effective(share, groups, name).level;
    named
        .into_iter()
        .filter(|name| *name != storage::shares::GUEST && level(name) != AccessLevel::None)
        .map(|name| json!({"name":name,"edit":level(name) == AccessLevel::Write}))
        .collect()
}

/// What a copy holds. What it has not whole comes from the last copy that has.
pub(super) fn contents(job: &Job, r: &Request, dir: &Path) -> Result<Value> {
    let mut cmd = repository(&r.plan, dir)?;
    everything::list_contents(&mut cmd);
    let mut rows: Vec<Value> =
        serde_json::from_slice(&execute(job, cmd, "snapshots", None)?).map_err(|_| FAILED)?;
    rows.retain(everything::described);
    let chosen = match r.snapshot.as_str() {
        "" => rows.len().checked_sub(1),
        id => rows.iter().position(|row| row["id"] == id),
    };
    let chosen = chosen.ok_or(NO_COPY)?;
    let mut lists: HashMap<&str, Value> = HashMap::new();
    let mut list = |row: &'_ Value| -> Result<Value> {
        let id = rows.iter().filter_map(|r| r["id"].as_str());
        let id = id.into_iter().find(|id| row["id"] == *id).ok_or(FAILED)?;
        if let Some(list) = lists.get(id) {
            return Ok(list.clone());
        }
        let mut cmd = repository(&r.plan, dir)?;
        cmd.args(["--no-lock", "dump", id, &format!("/{CONTENTS}")]);
        let mut list: Value =
            serde_json::from_slice(&execute(job, cmd, "browse", None)?).map_err(|_| FAILED)?;
        kinds(&mut list);
        lists.insert(id, list.clone());
        Ok(list)
    };
    let newest = &rows[chosen];
    // Newest first, and only of the same server.
    let copies = || {
        let earlier = rows[..=chosen].iter().rev();
        earlier.filter(|row| row["hostname"] == newest["hostname"])
    };
    let holds = |row: &Value, id: &str| {
        let mut tags = row["tags"].as_array().into_iter().flatten();
        let mark = everything::mark(id);
        tags.any(|tag| *tag == *mark)
    };
    let unreadable = |e| match e {
        FAILED | NO_REPOSITORY => still_there(job, &r.plan, dir, "browse"),
        e => Err(e),
    };
    let all = match list(newest) {
        Ok(all) => all,
        Err(e) => return unreadable(e).and(Err(NO_LIST)),
    };
    let mut items = Vec::new();
    for item in all["items"].as_array().into_iter().flatten() {
        let id = item["id"].as_str().ok_or(FAILED)?;
        let copy = copies().find(|row| holds(row, id));
        let mut found = item.clone();
        if let Some(copy) = copy {
            let of = list(copy).or_else(|e| unreadable(e).map(|()| Value::Null))?;
            let mut of = of["items"].as_array().into_iter().flatten();
            found["time"] = copy["time"].clone();
            if let Some(of) = of.find(|i| i["id"] == id) {
                found = of.clone();
                (found["snapshot"], found["time"]) = (copy["id"].clone(), copy["time"].clone());
            } else {
                // Without its list there is no telling where it was.
                found["unreadable"] = json!(true);
            }
        }
        let definition = found.as_object_mut().and_then(|i| i.remove("definition"));
        if definition.as_ref().is_some_and(|d| d["removed"] == true) {
            found["removed"] = json!(true);
        } else if let Some((definition, app)) = definition.zip(App::of(id)) {
            (found["uses"], found["agreed"]) = (json!(app.uses(&definition)), seal(&definition));
        }
        items.push(found);
    }
    // A selection that left settings out must not offer those of an old plan.
    let settings = copies().find(|row| {
        (row == &newest
            || newest["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|t| t == ALL_TAG)))
            && holds(row, "config")
    });
    let copy = |row: &Value| json!({"snapshot":row["id"],"time":row["time"]});
    let mut result = copy(newest);
    for key in ["server", "shareGroup", "smartPools"] {
        result[key] = all[key].clone();
    }
    result["settings"] = settings.map(copy).into();
    result["items"] = items.into();
    result["copies"] = rows
        .iter()
        .rev()
        .map(|row| json!({"snapshot":row["id"],"time":row["time"],"host":row["hostname"]}))
        .collect();
    Ok(result)
}

/// Says with each Smart folder of a list how its pool protected it, and whose
/// name another account has here.
fn kinds(list: &mut Value) {
    let pools = list["smartPools"].take();
    let homes = pools.as_array().into_iter().flatten();
    let homes: Vec<_> = homes
        .filter_map(|p| p["homes"].as_array())
        .flatten()
        .collect();
    for item in list["items"].as_array_mut().into_iter().flatten() {
        let Some(home) = homes.iter().find(|h| h["id"] == item["smart"]["home"]) else {
            continue;
        };
        let kind = match (home["kind"].as_str(), home["survives"].as_u64()) {
            (Some("parity"), Some(2..)) => "doubleParity",
            (Some("mirror"), Some(2..)) => "superSafe",
            (Some("mirror"), _) => "safe",
            (Some(kind), _) => kind,
            _ => continue,
        };
        item["smart"]["kind"] = json!(kind);
    }
    let items = list["items"].as_array_mut().into_iter().flatten();
    let people = items.filter_map(|i| i.pointer_mut("/smart/people")?.as_array_mut());
    for person in people.flatten() {
        let name = person["name"].as_str().unwrap_or_default();
        let here = storage::smart_pools::bring::number(name);
        person["other"] = json!(here.is_none() || person["number"] != json!(here));
    }
    list["smartPools"] = pools;
}

/// What the page sends back once somebody has seen what an app may use.
fn seal(definition: &Value) -> Value {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(definition.to_string());
    json!(data_encoding::HEXLOWER.encode(&hash))
}

fn definition(job: &Job, r: &Request, dir: &Path) -> Result<Value> {
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args(["--no-lock", "dump", &r.snapshot, &format!("/{CONTENTS}")]);
    let list: Value = match execute(job, cmd, "browse", None) {
        Ok(list) => serde_json::from_slice(&list).unwrap_or_default(),
        Err(FAILED | NO_REPOSITORY) => {
            still_there(job, &r.plan, dir, "browse").map(|()| Value::Null)?
        }
        Err(e) => return Err(e),
    };
    let mut items = list["items"].as_array().into_iter().flatten();
    let item = items.find(|i| i["id"] == *r.item);
    Ok(item.map_or(Value::Null, |i| i["definition"].clone()))
}

pub(super) fn stage_name(run: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(format!("{run}\n{id}"));
    format!("{STAGE}{}", data_encoding::HEXLOWER.encode(&hash[..12]))
}

fn made(result: std::result::Result<String, crate::operation::Refusal>) -> Result<()> {
    result.map(drop).map_err(|e| {
        tracing::error!(%e, "bringing back");
        NOT_MADE
    })
}

/// A folder of a pool: a dataset, a subvolume or, on an array, just a folder.
struct Place<'a> {
    pool: &'a ManagedPool,
    dataset: String,
    path: PathBuf,
}

impl<'a> Place<'a> {
    fn new(pool: &'a ManagedPool, name: &str) -> Self {
        let dataset = format!("{}/{name}", pool.name);
        let path = Path::new(POOL_ROOT).join(&dataset);
        Self {
            pool,
            dataset,
            path,
        }
    }
    fn there(&self) -> bool {
        match (self.pool.kind, self.path.to_str()) {
            (PoolKind::Array, _) => self.path.is_dir(),
            (_, Some(path)) => {
                storage::mounted_exactly_in(std::slice::from_ref(self.pool), &self.dataset, path)
            }
            _ => false,
        }
    }
    fn make(&self) -> Result<bool> {
        if self.there() {
            return Ok(false);
        }
        let zfs = |args: &[&str]| run("command-failed", "zfs", args);
        let exists = self.pool.kind == PoolKind::Zfs
            && zfs(&["list", "-H", "-o", "name", &self.dataset]).is_ok();
        let path = self.path.to_str().ok_or(NOT_MADE)?;
        match self.pool.kind {
            PoolKind::Zfs if exists => made(zfs(&["mount", &self.dataset]))?,
            PoolKind::Zfs if self.pool.encrypted => {
                made(zfs(&["create", "-o", "canmount=noauto", &self.dataset]))?;
                made(zfs(&["mount", &self.dataset]))?;
            }
            PoolKind::Zfs => made(zfs(&["create", &self.dataset]))?,
            PoolKind::Btrfs => made(run(
                "command-failed",
                "btrfs",
                &["subvolume", "create", path],
            ))?,
            PoolKind::Array => std::fs::create_dir(path).map_err(|_| NOT_MADE)?,
        }
        match self.there() {
            true => Ok(!exists),
            false => Err(NOT_MADE),
        }
    }
    fn rename(&self, to: &Self) -> Result<()> {
        if self.pool.kind != PoolKind::Zfs {
            let root = safe_fs::open_dir(&Path::new(POOL_ROOT).join(&self.pool.name));
            let root = root.map_err(|_| NOT_HERE)?;
            let name = |p: &Self| p.path.file_name().map(OsStr::to_owned).ok_or(NOT_MADE);
            let (from, to) = (name(self)?, name(to)?);
            let kept = fs::renameat_with(&root, &from, &root, &to, fs::RenameFlags::NOREPLACE);
            return match kept {
                // The merged view of an array can't promise that by itself.
                Err(rustix::io::Errno::INVAL) => {
                    vacant(&root, &to)?;
                    fs::renameat(&root, &from, &root, &to).map_err(|_| NOT_MADE)
                }
                done => done.map_err(|e| taken_or(e, NOT_MADE)),
            };
        }
        made(run(
            "command-failed",
            "zfs",
            &["rename", &self.dataset, &to.dataset],
        ))?;
        if to.there() {
            return Ok(());
        }
        made(run("mount-failed", "zfs", &["mount", &to.dataset]))
    }
    fn remove(&self) -> Result<()> {
        let path = self.path.to_str().ok_or(NOT_MADE)?;
        match self.pool.kind {
            PoolKind::Zfs => {
                if run("command-failed", "zfs", &["list", "-H", &self.dataset]).is_err() {
                    return Ok(());
                }
                made(run(
                    "command-failed",
                    "zfs",
                    &["destroy", "-r", &self.dataset],
                ))
            }
            _ if !self.there() => Ok(()),
            PoolKind::Btrfs => made(delete_subvolume(&self.path)),
            PoolKind::Array => std::fs::remove_dir_all(path).map_err(|_| NOT_MADE),
        }
    }
    fn started(&self, stage: &str) -> bool {
        let Ok(folder) = safe_fs::open_dir(&self.path) else {
            return false;
        };
        let mut buf = [0; 128];
        let len = fs::fgetxattr(&folder, STARTED, &mut buf[..]);
        len.is_ok_and(|len| buf[..len] == *stage.as_bytes())
            || self.mark(stage).is_some()
            || std::fs::read_dir(&self.path).is_ok_and(|mut d| d.next().is_none())
    }
    fn discard(&self, stage: &str) -> Result<()> {
        if !self.there() {
            let zfs = |args: &[&str]| run("command-failed", "zfs", args);
            if self.pool.kind != PoolKind::Zfs || zfs(&["list", "-H", &self.dataset]).is_err() {
                return Ok(());
            }
            made(zfs(&["mount", &self.dataset]))?;
        }
        if self.started(stage) {
            return self.remove();
        }
        tracing::error!(dataset = %self.dataset, "not made by this restore, so it stays");
        Ok(())
    }
    /// The data as it came, for the time an app starts on it.
    fn untouched(&self) -> (String, PathBuf) {
        let name = self.dataset.rsplit('/').next().unwrap_or_default();
        let folder = Path::new(POOL_ROOT).join(&self.pool.name);
        (
            format!("{}@{UNTOUCHED}", self.dataset),
            folder.join(".snapshots").join(name).join(UNTOUCHED),
        )
    }
    fn kept(&self) -> bool {
        let (snapshot, path) = self.untouched();
        match self.pool.kind {
            PoolKind::Zfs => run("command-failed", "zfs", &["list", "-H", &snapshot]).is_ok(),
            _ => path.is_dir(),
        }
    }
    fn keep(&self) -> Result<()> {
        let (snapshot, path) = self.untouched();
        if self.pool.kind == PoolKind::Zfs {
            return made(run("command-failed", "zfs", &["snapshot", &snapshot]));
        }
        std::fs::create_dir_all(path.parent().ok_or(NOT_MADE)?).map_err(|_| NOT_MADE)?;
        copy_subvolume(&self.path, &path, true)
    }
    fn unkeep(&self) -> Result<()> {
        let (snapshot, path) = self.untouched();
        if self.pool.kind == PoolKind::Zfs {
            return made(run("command-failed", "zfs", &["destroy", &snapshot]));
        }
        made(delete_subvolume(&path))?;
        let _ = path.parent().map(std::fs::remove_dir);
        Ok(())
    }
    fn rewind(&self) -> Result<()> {
        let (snapshot, path) = self.untouched();
        if self.pool.kind == PoolKind::Zfs {
            return made(run("command-failed", "zfs", &["rollback", "-r", &snapshot]));
        }
        if self.path.exists() {
            made(delete_subvolume(&self.path))?;
        }
        copy_subvolume(&path, &self.path, false)
    }
    fn mark(&self, stage: &str) -> Option<Value> {
        marked(&self.path, stage)
    }
}

/// Whether `run` brought `item` back as this folder.
pub(super) fn came_back(folder: &Path, run: &str, item: &str) -> bool {
    let stage = match item.starts_with("vm:") {
        true => bring_vm::stage_name(run, item),
        false => stage_name(run, item),
    };
    marked(folder, &stage).is_some()
}

pub(crate) fn coming_back(folder: &str) -> std::io::Result<Option<String>> {
    let dir = safe_fs::open_dir(Path::new(folder))?;
    let mut buf = [0; 128];
    match fs::fgetxattr(&dir, STARTED, &mut buf[..]) {
        Ok(len) => Ok(Some(String::from_utf8_lossy(&buf[..len]).into_owned())),
        Err(rustix::io::Errno::NODATA) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn published(path: &Path) -> Result<()> {
    let dir = safe_fs::open_dir(path).map_err(|_| NOT_MADE)?;
    match fs::fremovexattr(&dir, STARTED) {
        Ok(()) | Err(rustix::io::Errno::NODATA) => Ok(()),
        Err(_) => Err(NOT_MADE),
    }
}

pub(crate) fn start(folder: &Path, stage: &str) -> Result<()> {
    let folder = safe_fs::open_dir(folder).map_err(|_| NOT_MADE)?;
    let flags = fs::XattrFlags::empty();
    fs::fsetxattr(&folder, STARTED, stage.as_bytes(), flags).map_err(|_| NOT_MADE)
}

pub(super) fn marked(folder: &Path, stage: &str) -> Option<Value> {
    let folder = safe_fs::open_dir(folder).ok()?;
    let mut buf = vec![0; 64 * 1024];
    let len = fs::fgetxattr(&folder, MARK, &mut buf[..]).ok()?;
    let mark: Value = serde_json::from_slice(&buf[..len]).ok()?;
    (mark["stage"] == stage).then_some(mark)
}

/// Says on the finished folder what it is, before it gets its name.
pub(super) fn mark(folder: &Path, done: &Value) -> Result<()> {
    mark_folder(folder, done, false)
}

pub(super) fn mark_folder(folder: &Path, done: &Value, smart: bool) -> Result<()> {
    let folder = safe_fs::open_dir(folder).map_err(|_| NOT_MADE)?;
    let done = done.to_string();
    fs::fsetxattr(&folder, MARK, done.as_bytes(), fs::XattrFlags::empty()).map_err(|_| NOT_MADE)?;
    if !smart {
        let _ = fs::fremovexattr(&folder, STARTED);
    }
    fs::syncfs(&folder).map_err(|_| NOT_MADE)
}

pub(super) fn snapshot_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Writes a pool to its disks. A rename can still be lost before that, and with
/// it the name of a folder that is said to be back.
pub(super) fn on_disk(pool: &ManagedPool) -> Result<()> {
    storage::settle(Some(pool), &Path::new(POOL_ROOT).join(&pool.name)).map_err(|e| match e.0 {
        "disk-missing" => NOT_HERE,
        _ => NOT_MADE,
    })
}

fn delete_subvolume(path: &Path) -> std::result::Result<String, crate::operation::Refusal> {
    let path = path.to_string_lossy();
    run("command-failed", "btrfs", &["subvolume", "delete", &path])
}

fn copy_subvolume(from: &Path, to: &Path, read_only: bool) -> Result<()> {
    let (from, to) = (from.to_string_lossy(), to.to_string_lossy());
    let mut args = vec!["subvolume", "snapshot"];
    args.extend(read_only.then_some("-r"));
    args.extend([&*from, &*to]);
    made(run("command-failed", "btrfs", &args))
}

/// Resolve the destination once, before creating anything in it. The queue
/// saves the actual home in its existing place field, including for cleanup.
pub(super) fn app_home(
    job: &Job,
    r: &Request,
    dir: &Path,
    state: &storage::state::StateFiles,
) -> Result<Option<Value>> {
    use storage::smart_pools::workloads;
    if App::of(&r.item).is_none() && !r.item.starts_with("vm:") {
        return Ok(None);
    }
    let (home, _) = r.destination.split_once('/').ok_or(INVALID)?;
    if state
        .durable_checked()
        .map_err(|_| NOT_HERE)?
        .pools
        .iter()
        .any(|p| p.name == home)
    {
        return Ok(None);
    }
    if workloads::is_alias(home) {
        if !workloads::admitted().contains_key(home) {
            workloads::request(Some(home)).map_err(|_| bring_smart::BUSY)?;
        }
        return Ok(None);
    }
    let Some(pool) = bring_smart::named(home)? else {
        return Err(NOT_HERE);
    };
    if !snapshot_id(&r.snapshot) || !directory(&r.path) {
        return Err(INVALID);
    }
    let bytes = size(job, r, dir)?;
    let alias = pool
        .app_home(bytes)
        .map_err(|e| {
            tracing::warn!(%e, "opening storage for restored apps");
            bring_smart::BUSY
        })?
        .ok_or(
            "Apps need room for Safe storage on this pool. Free some space or choose another pool.",
        )?;
    Ok(Some(json!({"appHome":alias})))
}

pub(super) fn pool(state: &storage::state::Durable, name: &str) -> Result<ManagedPool> {
    let pool = state
        .pools
        .iter()
        .find(|p| p.name == name)
        .ok_or(NOT_HERE)?;
    let there = match pool.kind {
        PoolKind::Array => storage::array::whole(pool),
        _ => storage::mounted_at(&format!("{POOL_ROOT}/{name}")),
    };
    match there {
        true => Ok(pool.clone()),
        false => Err(NOT_HERE),
    }
}

#[derive(Clone, Copy)]
enum App<'a> {
    Store(&'a str),
    Own(&'a str),
}

impl<'a> App<'a> {
    fn of(item: &'a str) -> Option<Self> {
        match item.split_once(':')? {
            ("app", id) => Some(Self::Store(id)),
            ("custom", id) => Some(Self::Own(id)),
            _ => None,
        }
    }
    fn there(self, apps: &Apps) -> Result<bool> {
        match self {
            Self::Store(id) => Ok(apps.known(id)),
            Self::Own(id) => crate::apps::custom::there(id).map_err(|_| UNAVAILABLE),
        }
    }
    fn uses(self, saved: &Value) -> Vec<Value> {
        match self {
            Self::Store(_) => crate::apps::back::uses(saved),
            Self::Own(_) => crate::apps::custom::uses(saved),
        }
    }
    /// Leaves the data of an app that was removed before the backup without it.
    fn keep(self, apps: &Apps, data: &Place, saved: &Value) -> Result<()> {
        let pool = &data.pool.name;
        let kept = match self {
            Self::Store(id) => crate::apps::back::keep(apps, id, pool, &data.dataset, saved)
                .map_err(|e| e.to_string()),
            Self::Own(id) => crate::apps::custom::keep(id, pool, saved),
        };
        kept.map_err(|e| {
            tracing::error!(%e, "noting the data of a removed app");
            NOT_SET_UP
        })
    }
    /// Starts it on its data, which goes back to how it came if that fails.
    /// Returns whether somebody has to allow first what it may use.
    fn set_up(
        self,
        job: &Job,
        r: &Request,
        apps: &Apps,
        data: &Place,
        saved: &Value,
    ) -> Result<bool> {
        let pool = &data.pool.name;
        let agreed = seal(saved) == *r.agreed || self.uses(saved).is_empty();
        match self {
            Self::Own(id) => {
                use crate::apps::custom::Back;
                match crate::apps::custom::bring(id, pool, saved, agreed, || job.check()) {
                    Ok(Back::Runs) => Ok(false),
                    Ok(Back::Approve) => Ok(true),
                    Ok(Back::Stopped) => Err(NOT_STARTED),
                    Err(e) => {
                        tracing::error!(%id, %e, "setting an app up again");
                        job.check().and(Err(NOT_SET_UP))
                    }
                }
            }
            Self::Store(id) => {
                if data.kept() {
                    if crate::apps::back::goes_on(apps, id)? {
                        data.unkeep()?;
                        return Ok(false);
                    }
                    crate::apps::back::clear(apps, id);
                    data.rewind()?;
                } else if apps.known(id) {
                    return Ok(false);
                } else if agreed {
                    data.keep()?;
                } else {
                    return Ok(true);
                }
                let done = crate::apps::back::bring(apps, id, pool, saved, |choice| {
                    let item = if choice.starts_with("smart:") {
                        choice.clone()
                    } else {
                        format!("share:{choice}")
                    };
                    let Some(place) = r.restored_folders.get(&item) else {
                        return Ok(true);
                    };
                    let (name, folder) = place.split_once('/').ok_or(INVALID)?;
                    const WRONG: &str = "The shared folder couldn't be matched to this backup. Bring the folder back before starting the app.";
                    let Some(pool) = bring_smart::named(name)? else {
                        let path = Path::new(POOL_ROOT).join(place);
                        let state = apps.storage.durable_checked().map_err(|_| NOT_HERE)?;
                        let matches = state
                            .shares
                            .iter()
                            .any(|s| s.name == *choice && Path::new(&s.path) == path);
                        return if matches && came_back(&path, &r.run, &item) {
                            Ok(true)
                        } else {
                            Err(WRONG)
                        };
                    };
                    let found = pool
                        .named(folder)
                        .map_err(|_| bring_smart::BUSY)?
                        .ok_or(WRONG)?;
                    let mark =
                        marked(Path::new(&found.path), &stage_name(&r.run, &item)).ok_or(WRONG)?;
                    if mark["was"] != item {
                        return Err(WRONG);
                    }
                    *choice = format!("smart:{}", found.id);
                    pool.shared(&found.id).map_err(|_| bring_smart::BUSY)
                });
                if done.is_err() {
                    data.rewind()?;
                }
                data.unkeep()?;
                done.map(|()| false)
            }
        }
    }
}

fn hand_over(folder: &Path, saved: &Value) -> Result<()> {
    let path = folder.to_str().ok_or(NOT_MADE)?;
    for ((then, now), sign) in crate::apps::back::owners(saved).into_iter().zip(["", ":"]) {
        let (Some(then), Some(now)) = (then, now) else {
            continue;
        };
        if then != u64::from(now) && (100..=60000).contains(&then) {
            let from = format!("--from={sign}{then}");
            let to = format!("{sign}{now}");
            made(run(
                "command-failed",
                "chown",
                &["-R", "-P", "-h", &from, "--", &to, path],
            ))?;
        }
    }
    Ok(())
}

/// Brings one folder of a copy back as `destination`, which must be free, and
/// sets the app up that it belongs to.
pub(super) fn bring(job: &Job, r: &Request, dir: &Path, vms: &Vms) -> Result<Value> {
    let (home, name) = r.destination.split_once('/').ok_or(INVALID)?;
    let app = App::of(&r.item);
    let named = match app {
        Some(App::Store(id)) => storage::valid_name(id) && name == format!("app-{id}"),
        Some(App::Own(id)) => crate::apps::custom::is_id(id) && name == format!("app-{id}"),
        None => !crate::apps::boundary::reserved(&r.destination),
    };
    // All of this comes from the backup, which can hold anything.
    if !named
        || !storage::shares::valid_dataset(&r.destination)
        || names::is_reserved_dataset(&r.destination)
        || !directory(&r.path)
        || !snapshot_id(&r.snapshot)
    {
        return Err(INVALID);
    }
    let state = &vms.storage;
    let durable = state.workloads_checked().map_err(|_| NOT_HERE)?;
    if app.is_none() {
        if storage::smart_pools::workloads::is_alias(home) {
            return Err(APPS_ONLY);
        }
        if !durable.pools.iter().any(|p| p.name == home)
            && let Some(pool) = bring_smart::named(home)?
        {
            return bring_smart::bring(job, r, dir, &pool, name);
        }
    }
    state.require_unlocked(home).map_err(|_| NOT_HERE)?;
    let pool = pool(&durable, home)?;
    if app.is_some() && pool.kind == PoolKind::Array {
        return Err(NO_APPS);
    }
    job.homes.lock().unwrap().push(home.into());
    let apps = &Apps::system(state.clone());
    let saved = match app {
        Some(_) => definition(job, r, dir)?,
        None => Value::Null,
    };
    let hidden = stage_name(&r.run, &r.item);
    let (stage, target) = (Place::new(&pool, &hidden), Place::new(&pool, name));
    let mut result = match target.mark(&hidden) {
        Some(done) => done,
        None => {
            let listed = durable
                .pools
                .iter()
                .any(|p| p.kind != PoolKind::Array && p.datasets.contains(&target.dataset));
            let taken = app.map_or(Ok(false), |app| app.there(apps))?;
            if taken || listed || std::fs::symlink_metadata(&target.path).is_ok() {
                return Err(EXISTS);
            }
            let new = stage.make()?;
            if new {
                start(&stage.path, &hidden)?;
            }
            let mut done = if app.is_some() && r.accept_partial {
                // Use exactly the files the person reviewed, without another restore.
                stage.mark(&hidden).ok_or(NOT_MADE)?
            } else {
                fill(job, r, dir, &stage.path, new).inspect_err(|e| {
                    if new && *e == NO_ROOM {
                        let _ = stage.remove();
                    }
                })?
            };
            if app.is_some() && done["badCount"] != 0 && !r.accept_partial {
                done["stage"] = json!(hidden);
                mark(&stage.path, &done)?;
                done["needsChoice"] = json!(true);
                return Ok(done);
            }
            hand_over(&stage.path, &saved)?;
            done["stage"] = json!(hidden);
            mark(&stage.path, &done)?;
            if pool.kind == PoolKind::Array {
                on_disk(&pool)?;
            }
            job.check()?;
            if app.is_some() && target.kept() {
                target.unkeep()?;
            }
            stage.rename(&target)?;
            done
        }
    };
    on_disk(&pool)?;
    let listed = state.update_durable(|s| {
        if let Some(pool) = s.pools.iter_mut().find(|p| p.name == home)
            && !pool.datasets.contains(&target.dataset)
        {
            pool.datasets.push(target.dataset.clone());
        }
        Ok(())
    });
    listed.map_err(|_| NOT_MADE)?;
    result["dataset"] = json!(target.dataset);
    if let Some(app) = app {
        if saved.is_null() {
            return Err(NO_DEFINITION);
        }
        if saved["removed"] == true {
            app.keep(apps, &target, &saved)?;
            result["removed"] = json!(true);
            return Ok(result);
        }
        *job.phase.lock().unwrap() = "app".into();
        result["approve"] = json!(app.set_up(job, r, apps, &target, &saved)?);
    }
    Ok(result)
}

pub(super) fn forget(r: &Request, vms: &Vms) -> Result<Value> {
    let durable = vms.storage.workloads_checked().map_err(|_| NOT_HERE)?;
    let stage = |id: &str| stage_name(&r.run, id);
    let gone = r
        .left
        .iter()
        .filter(|(id, home)| match pool(&durable, home) {
            Ok(pool) if id.starts_with("vm:") => bring_vm::forget(pool.kind, home, &r.run, id),
            Ok(pool) => Place::new(&pool, &stage(id)).discard(&stage(id)).is_ok(),
            Err(_) if durable.pools.iter().any(|p| p.name == *home) => false,
            Err(_) if storage::smart_pools::workloads::is_alias(home) => {
                storage::smart_pools::workloads::destroyed(home).unwrap_or(false)
            }
            Err(_) => match bring_smart::named(home) {
                Ok(Some(pool)) => bring_smart::forget(&pool, &r.run, id),
                Ok(None) => true,
                Err(_) => false,
            },
        });
    Ok(json!({"run":r.run,"gone":gone.collect::<Vec<_>>()}))
}

#[repr(C)]
struct MountAttr {
    set: u64,
    clear: u64,
    propagation: u64,
    userns: u64,
}

#[allow(unsafe_code, reason = "neither libc nor nix wraps mount_setattr")]
fn writable(path: &Path, writable: bool, below: bool) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| INVALID)?;
    const READ_ONLY: u64 = 1;
    let attr = MountAttr {
        set: if writable { 0 } else { READ_ONLY },
        clear: if writable { READ_ONLY } else { 0 },
        propagation: 0,
        userns: 0,
    };
    let flags = if below { libc::AT_RECURSIVE } else { 0 };
    // SAFETY: the path and the struct, of the size given, outlive the call.
    let done = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            libc::AT_FDCWD,
            path.as_ptr(),
            flags,
            &raw const attr,
            size_of::<MountAttr>(),
        )
    };
    if done == 0 { Ok(()) } else { Err(FAILED) }
}

/// For a thread of its own: shows `stage` as `at`, and lets it write only
/// there and in `dir`, whatever links and names a backup holds.
fn confine(dir: &Path, stage: &Path, at: &Path) -> Result<()> {
    use nix::mount::{MsFlags, mount};
    nix::sched::unshare(nix::sched::CloneFlags::CLONE_NEWNS).map_err(|_| FAILED)?;
    let none = None::<&str>;
    let flags = MsFlags::MS_REC | MsFlags::MS_SLAVE;
    mount(none, "/", none, flags, none).map_err(|_| FAILED)?;
    for (from, to) in [(dir, dir), (stage, at)] {
        mount(Some(from), to, none, MsFlags::MS_BIND, none).map_err(|_| FAILED)?;
    }
    writable(Path::new("/"), false, true)?;
    writable(dir, true, false)?;
    writable(at, true, false)?;
    // A device file would open a disk to whoever may write to the folder.
    rustix::thread::remove_capability_from_bounding_set(rustix::thread::CapabilitySet::MKNOD)
        .map_err(|_| FAILED)
}

pub(super) fn grow(home: &str, need: u64) -> Result<()> {
    use storage::smart_pools::workloads;
    if workloads::is_alias(home)
        && !workloads::make_room(home, need).map_err(|_| bring_smart::BUSY)?
    {
        return Err(NO_ROOM);
    }
    Ok(())
}

pub(super) fn room(job: &Job, space: &fs::StatVfs, need: u64) -> Result<()> {
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    let missing = need.saturating_sub(free);
    job.missing.store(missing, Relaxed);
    if missing == 0 { Ok(()) } else { Err(NO_ROOM) }
}

/// Every file and folder of a copy, by its path in there.
fn walk(
    job: &Job,
    r: &Request,
    dir: &Path,
    visit: &mut (dyn FnMut(&Path, &Value) + Send),
) -> Result<()> {
    let root = Path::new(&r.path);
    let mut list = repository(&r.plan, dir)?;
    list.args([
        "--no-lock",
        "--json",
        "ls",
        "--recursive",
        &r.snapshot,
        &r.path,
    ]);
    let mut found = false;
    let mut visit = |node: &Value| {
        let path = Path::new(node["path"].as_str().unwrap_or_default());
        found |= path == root;
        if let Ok(rel) = path.strip_prefix(root)
            && rel != Path::new("")
        {
            visit(rel, node);
        }
    };
    match execute(job, list, "restore", Some(Output::Nodes(&mut visit))) {
        Err(FAILED | NO_REPOSITORY) => still_there(job, &r.plan, dir, "restore").and(Err(NO_LIST)),
        Ok(_) if !found => Err(NO_LIST),
        done => done.map(drop),
    }
}

pub(super) fn size(job: &Job, r: &Request, dir: &Path) -> Result<u64> {
    let mut total = 0u64;
    walk(job, r, dir, &mut |_, node| {
        total = total.saturating_add(node["size"].as_u64().unwrap_or(0));
    })?;
    job.total.store(total, Relaxed);
    Ok(total)
}

/// Restores into `stage`, skipping what is there already, and looks whether
/// every file arrived. Those that are damaged are left out and named.
pub(super) fn fill(job: &Job, r: &Request, dir: &Path, stage: &Path, new: bool) -> Result<Value> {
    fill_sized(job, r, dir, stage, new, size(job, r, dir)?)
}

pub(super) fn fill_sized(
    job: &Job,
    r: &Request,
    dir: &Path,
    stage: &Path,
    new: bool,
    total: u64,
) -> Result<Value> {
    let root = Path::new(&r.path);
    let folder = safe_fs::open_dir(stage).map_err(|_| NOT_MADE)?;
    if let Some((home, _)) = r.destination.split_once('/')
        && App::of(&r.item).is_some()
        && storage::smart_pools::workloads::is_alias(home)
    {
        let mut need = total;
        if !new {
            walk(job, r, dir, &mut |rel, node| {
                if let Some(bytes) = node["size"].as_u64()
                    && same_size(&folder, rel, Some(bytes))
                {
                    need = need.saturating_sub(bytes);
                }
            })?;
        }
        grow(home, need)?;
        room(job, &fs::fstatvfs(&folder).map_err(|_| NOT_MADE)?, need)?;
    } else if new {
        let space = fs::fstatvfs(&folder).map_err(|_| NOT_MADE)?;
        room(job, &space, total)?;
    }

    let back = dir.join("back");
    let at = back.join(root.strip_prefix("/").map_err(|_| INVALID)?);
    std::fs::create_dir_all(&at).map_err(|_| FAILED)?;
    let errors = dir.join("errors");
    let include: String = (r.path.chars())
        .flat_map(|c| {
            matches!(c, '*' | '?' | '[' | '\\')
                .then_some('\\')
                .into_iter()
                .chain([c])
        })
        .collect();
    let restore = || {
        confine(dir, stage, &at)?;
        let mut cmd = repository(&r.plan, dir)?;
        cmd.args(["--no-lock", "--json", "restore", &r.snapshot])
            .args(["--exclude-xattr", "security.capability"])
            .args(["--exclude-xattr", "trusted.enzimos.*"])
            // XFS lists each ACL a second time under these names, and restic
            // would remove the ACL with the name it does not know.
            .args(["--exclude-xattr", "trusted.SGI_ACL_*"])
            .args(["--include", &include, "--target"])
            .arg(&back)
            .stderr(File::create(&errors).map_err(|_| FAILED)?);
        let mut progress = |v: &Value| {
            let n = |key: &str| v[key].as_u64().unwrap_or(0);
            let done = n("bytes_restored").saturating_add(n("bytes_skipped"));
            job.bytes.fetch_max(done, Relaxed);
        };
        execute(job, cmd, "restore", Some(Output::Nodes(&mut progress)))
    };
    let once = || -> Result<BTreeMap<PathBuf, bool>> {
        let mut bad = BTreeMap::new();
        let done = std::thread::scope(|scope| scope.spawn(restore).join());
        match done.map_err(|_| FAILED)? {
            Ok(_) => return Ok(bad),
            Err(FAILED | UNREADABLE | NO_REPOSITORY) => {}
            Err(e) => return Err(e),
        }
        // Files that can't be read because the place went away are fine.
        still_there(job, &r.plan, dir, "restore")?;
        let log = std::fs::read(&errors).map_err(|_| FAILED)?;
        let log = String::from_utf8_lossy(&log);
        if reason(None, &log) == NO_SPACE {
            return Err(NO_ROOM);
        }
        if !went_through(&log) {
            return Err(FAILED);
        }
        for line in log.lines() {
            let Ok(line) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let item = Path::new(line["item"].as_str().unwrap_or_default());
            if let Ok(rel) = item.strip_prefix(root) {
                let message = line["error"]["message"].as_str().unwrap_or_default();
                *bad.entry(rel.to_owned()).or_default() |= !only_rights(message);
            }
        }
        for (rel, _) in bad.iter().filter(|(_, damaged)| **damaged) {
            let _ = safe_fs::remove_file_beneath(&folder, rel);
        }
        if bad.is_empty() { Err(FAILED) } else { Ok(bad) }
    };
    let mut bad = once()?;
    if !bad.is_empty() {
        // The place may have been away for a moment. What is really damaged
        // fails again, and nothing else does.
        let first = std::mem::replace(&mut bad, once()?);
        if bad.keys().any(|rel| !first.contains_key(rel)) {
            return Err(if r.plan.kind == "local" {
                FAILED
            } else {
                UNREACHABLE
            });
        }
    }
    let mut files = 0u64;
    walk(job, r, dir, &mut |rel, node| {
        let whole = match node["type"].as_str() {
            Some("file") => {
                files += 1;
                same_size(&folder, rel, node["size"].as_u64())
            }
            Some("dir") => safe_fs::open_dir_beneath(&folder, rel).is_ok(),
            // Programs make their sockets again.
            Some("socket") => true,
            _ => safe_fs::entry_beneath(&folder, rel).is_ok(),
        };
        if !whole {
            bad.insert(rel.to_owned(), true);
        }
    })?;
    if file_source(&r.item) {
        crate::files::deleted::remove_restored_bin(&folder).map_err(|_| FAILED)?;
    }
    if App::of(&r.item).is_some() {
        bad.retain(|_, damaged| *damaged);
    }
    let named = bad.keys().take(NAMED);
    let named: Vec<_> = named.map(|p| p.to_string_lossy()).collect();
    Ok(json!({"files":files,"bytes":total,"badCount":bad.len(),"bad":named}))
}

/// Whether restic got to the end and counted its errors. One that was killed
/// has not named every file it left out.
fn went_through(log: &str) -> bool {
    let last = log.lines().rfind(|l| !l.trim().is_empty());
    last.is_some_and(|l| l.contains("There were ") && l.contains(" errors"))
}

/// The file itself came back, but not all that belongs to it.
fn only_rights(message: &str) -> bool {
    let message = message.to_lowercase();
    ["lchown", "chmod", "utime", "chtimes", "xattr"]
        .iter()
        .any(|part| message.split(' ').next().is_some_and(|w| w.contains(part)))
}

fn same_size(folder: &OwnedFd, rel: &Path, size: Option<u64>) -> bool {
    let Ok(stat) = safe_fs::entry_beneath(folder, rel) else {
        return false;
    };
    // A program that runs as root for everybody has no place in a folder.
    if stat.st_uid == 0
        && stat.st_mode & 0o4000 != 0
        && let Ok(file) = safe_fs::open_file_beneath(folder, rel)
    {
        let _ = fs::fchmod(&file, Mode::from_raw_mode(stat.st_mode & 0o1777));
    }
    fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile
        && u64::try_from(stat.st_size).ok() == size
}
