use super::status::refusal;
use super::{Plan, Record, Result, State};
use crate::apps::{Apps, boundary};
use crate::storage::{self, POOL_ROOT, state::StateFiles};
use enzimos_server_apps::custom::{Kind, Stack};
use enzimos_server_protocol::PoolKind;
use nix::sys::stat::Mode;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) const APP_USERS: std::ops::Range<u32> = 700_000..800_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Storage {
    pub pool_uuid: String,
    pub root: String,
    pub dataset: String,
    pub paths: BTreeMap<String, Vec<String>>,
    pub identities: BTreeMap<String, (u64, u64)>,
}

fn command(program: &str, args: &[&str]) -> Result<String> {
    storage::run("app-storage", program, args)
        .map(|s| s.trim().into())
        .map_err(|_| format!("{program} could not verify app storage"))
}
fn pool(state: &StateFiles, name: &str) -> Result<(PoolKind, String)> {
    let durable = state
        .workloads_checked()
        .map_err(|_| "Pool inventory unavailable")?;
    let p = durable
        .pools
        .iter()
        .find(|p| p.name == name && storage::valid_name(name))
        .ok_or(refusal::POOL_UNKNOWN)?;
    state.require_unlocked(name).map_err(|e| e.1)?;
    let path = format!("{POOL_ROOT}/{name}");
    let uuid = match p.kind {
        PoolKind::Zfs => {
            if command("findmnt", &["-n", "-o", "SOURCE", "--mountpoint", &path])? != name {
                return Err(refusal::POOL_NOT_MOUNTED.into());
            }
            command("zpool", &["get", "-H", "-o", "value", "guid", name])?
        }
        PoolKind::Btrfs => {
            let mounts = storage::btrfs_mounts::at(&path);
            let subvolume = match mounts.as_deref() {
                Ok([mount]) => mount.subvolume,
                _ => None,
            };
            if !subvolume
                .is_some_and(|id| storage::btrfs_mounts::is(&path, &p.uuid, id).unwrap_or_default())
            {
                return Err(refusal::POOL_WRONG.into());
            }
            p.uuid.clone()
        }
        PoolKind::Array => return Err(refusal::POOL_KIND.into()),
    };
    if uuid.is_empty() {
        return Err("Missing pool identity".into());
    }
    Ok((p.kind, uuid))
}

pub(super) fn resolve(id: &str, stack: &Stack) -> Result<(Storage, Vec<File>)> {
    let state = StateFiles::system();
    let (_, pool_uuid) = pool(&state, &stack.pool)?;
    let dataset = format!("{}/app-{id}", stack.pool);
    let root = format!("{POOL_ROOT}/{dataset}");
    boundary::check_allocation(&state, Path::new(&root)).map_err(|e| e.1)?;
    let shares = state
        .durable_checked()
        .map_err(|_| "Share inventory unavailable")?
        .shares;
    let mut identities = BTreeMap::new();
    let mut paths = BTreeMap::new();
    let mut files = vec![];
    for (name, service) in &stack.services {
        let mut sources = vec![];
        for mount in &service.mounts {
            let path = match mount.kind {
                Kind::Data => format!("{root}/{}", mount.source),
                Kind::Host => {
                    let meta =
                        std::fs::metadata(&mount.source).map_err(|_| refusal::SERVER_FOLDER)?;
                    identities.insert(mount.source.clone(), (meta.dev(), meta.ino()));
                    mount.source.clone()
                }
                Kind::Share => {
                    let share = shares
                        .iter()
                        .find(|s| s.name == mount.source)
                        .ok_or(refusal::SHARE_UNKNOWN)?;
                    if share.read_only && !mount.read_only
                        || !storage::mounted_exactly(&state, &share.source, &share.path)
                    {
                        return Err(refusal::SHARE_UNAVAILABLE.into());
                    }
                    let (file, identity) =
                        boundary::check_share(&state, Path::new(&share.path)).map_err(|e| e.1)?;
                    files.push(file);
                    identities.insert(share.path.clone(), identity);
                    share.path.clone()
                }
            };
            sources.push(path);
        }
        paths.insert(name.clone(), sources);
    }
    Ok((
        Storage {
            pool_uuid,
            root,
            dataset,
            paths,
            identities,
        },
        files,
    ))
}

pub(super) fn storage_id(plan: &Plan) -> Result<String> {
    identity(&plan.stack.pool, &plan.storage)
}
pub(super) fn pool_id(name: &str) -> Result<String> {
    pool(&StateFiles::system(), name).map(|(_, uuid)| uuid)
}
pub(super) fn identity(name: &str, data: &Storage) -> Result<String> {
    let root = &data.root;
    match pool(&StateFiles::system(), name)?.0 {
        PoolKind::Zfs => command("zfs", &["get", "-Hp", "-o", "value", "guid", &data.dataset]),
        PoolKind::Btrfs => subvolume(root, "UUID:")?.ok_or("Subvolume identity unavailable".into()),
        _ => Err("Unsupported pool".into()),
    }
}
fn subvolume(path: &str, field: &str) -> Result<Option<String>> {
    Ok(command("btrfs", &["subvolume", "show", path])?
        .lines()
        .find_map(|line| line.trim().strip_prefix(field))
        .map(|value| value.trim().to_owned()))
}
fn quota(data: &Storage, kind: PoolKind, bytes: u64, create: bool) -> Result<()> {
    let bytes = bytes.to_string();
    let limit = match kind {
        PoolKind::Zfs => {
            if create {
                command("zfs", &["set", &format!("refquota={bytes}"), &data.dataset])?;
            }
            command(
                "zfs",
                &["get", "-Hp", "-o", "value", "refquota", &data.dataset],
            )?
        }
        PoolKind::Btrfs => {
            if create {
                command("btrfs", &["quota", "enable", &data.root])?;
                command("btrfs", &["qgroup", "limit", &bytes, &data.root])?;
            }
            let sub = command("btrfs", &["inspect-internal", "rootid", &data.root])?;
            command("btrfs", &["qgroup", "show", "--raw", "-r", &data.root])?
                .lines()
                .find_map(|line| {
                    let mut row = line.split_whitespace();
                    if row.next()? != format!("0/{sub}") {
                        return None;
                    }
                    row.nth(2).map(str::to_owned)
                })
                .ok_or("Cannot verify btrfs app quota")?
        }
        _ => return Err("Unsupported quota".into()),
    };
    if limit != bytes {
        return Err("The app data quota has not been enforced".into());
    }
    Ok(())
}

// Referenced bytes can lag both writes and deletions until the next transaction.
fn sync_usage(data: &Storage, kind: PoolKind) -> Result<()> {
    match kind {
        PoolKind::Zfs => command("zpool", &["sync", data.dataset.split('/').next().unwrap()])?,
        PoolKind::Btrfs => command("btrfs", &["filesystem", "sync", &data.root])?,
        _ => return Err("Unsupported quota".into()),
    };
    Ok(())
}

fn restore_quota(data: &Storage, kind: PoolKind, limit: u64) -> Result<()> {
    sync_usage(data, kind)?;
    quota(data, kind, limit, true)
}

pub(in crate::apps) struct RestoreSpace {
    data: Storage,
    kind: PoolKind,
    original: u64,
    normal: u64,
    used: u64,
    pub(in crate::apps) temporary: u64,
}

impl RestoreSpace {
    pub(super) fn new(plan: &Plan, original_gib: u32) -> Result<Self> {
        let home = &plan.stack.pool;
        let normal = u64::from(plan.stack.data_gib) << 30;
        let kind = pool(&StateFiles::system(), home)?.0;
        sync_usage(&plan.storage, kind)?;
        let used = size(home, &plan.storage)?.1;
        Ok(Self {
            data: plan.storage.clone(),
            kind,
            original: u64::from(original_gib) << 30,
            used,
            normal,
            temporary: used
                .checked_add(normal.max(u64::from(original_gib) << 30))
                .ok_or("App size overflow")?,
        })
    }

    pub(in crate::apps) fn choose_limit(&mut self) -> Result<u32> {
        if self.original >= self.normal {
            self.normal = self.original;
        } else {
            // Only the unpacked tree needs to fit. The old tree is still present.
            let home = self.data.dataset.split('/').next().unwrap();
            sync_usage(&self.data, self.kind)?;
            let referenced = size(home, &self.data)?.1;
            if referenced.saturating_sub(self.used) <= self.original {
                self.normal = self.original;
            }
        }
        Ok((self.normal >> 30) as u32)
    }

    pub(in crate::apps) fn expand(&self) -> Result<()> {
        quota(&self.data, self.kind, self.temporary, true)
    }

    pub(in crate::apps) fn snapshot(&self, name: &str) -> Result<()> {
        snapshot(
            self.data.dataset.split('/').next().unwrap(),
            &self.data,
            name,
        )
    }

    pub(in crate::apps) fn finish(&self, success: bool, point: Option<&str>) -> Result<()> {
        if !success && let Some(name) = point {
            discard(self.kind, &self.data, name)?;
        }
        let limit = if success { self.normal } else { self.original };
        restore_quota(&self.data, self.kind, limit)
    }
}

fn discard(kind: PoolKind, data: &Storage, name: &str) -> Result<()> {
    if kind == PoolKind::Zfs {
        let target = format!("{}@{name}", data.dataset);
        let rows = command(
            "zfs",
            &[
                "list",
                "-H",
                "-t",
                "snapshot",
                "-o",
                "name",
                "-d",
                "1",
                &data.dataset,
            ],
        )?;
        if rows.lines().any(|row| row == target) {
            command("zfs", &["destroy", &target])?;
        }
    } else {
        let pool = data.dataset.split('/').next().unwrap();
        let path = format!("{POOL_ROOT}/{pool}/.snapshots/{name}");
        if Path::new(&path).try_exists().map_err(|e| e.to_string())? {
            command("btrfs", &["subvolume", "delete", &path])?;
        }
    }
    Ok(())
}

impl Held<'_> {
    pub(super) fn discard_restore_point(&self, name: &str) -> Result<()> {
        discard(pool(&StateFiles::system(), self.pool)?.0, self.data, name)
    }

    pub(super) fn reset_limit(&self, gib: u32) -> Result<()> {
        restore_quota(
            self.data,
            pool(&StateFiles::system(), self.pool)?.0,
            u64::from(gib) << 30,
        )
    }
}

pub(super) fn setup(plan: &Plan, existing: Option<&str>) -> Result<String> {
    let state = StateFiles::system();
    let apps = Apps::system(state.clone());
    let data = &plan.storage;
    let (_, uuid) = pool(&state, &plan.stack.pool)?;
    if data.pool_uuid != uuid {
        return Err(refusal::POOL_CHANGED.into());
    }
    if existing.is_none() {
        crate::apps::create_dataset(&apps, &plan.stack.pool, &data.dataset, &data.root)
            .map_err(|e| e.1)?;
    }
    if !storage::mounted_exactly(&state, &data.dataset, &data.root) {
        return Err("App data unavailable".into());
    }
    let current = storage_id(plan)?;
    if current.is_empty() || existing.is_some_and(|s| s != current) {
        return Err("App dataset changed".into());
    }
    Ok(current)
}

pub(super) fn owned_data_mounts(stack: &Stack) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for (key, s) in &stack.services {
        let folders = s
            .mounts
            .iter()
            .filter(|m| m.kind == Kind::Data)
            .map(|m| m.source.clone())
            .collect::<BTreeSet<_>>();
        if !folders.is_empty() {
            out.insert(key.clone(), folders);
        }
    }
    out
}

pub(super) const RETAINED: &str =
    "Existing retained data folder requires explicit reuse confirmation: ";

pub(super) fn retained_reuses(
    root: &Path,
    proposed: &Stack,
    current_mounts: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeSet<String>> {
    let mut reuses = BTreeSet::new();
    if !root.try_exists().map_err(|_| "App data root unreadable")? {
        return Ok(reuses);
    }
    for (key, s) in &proposed.services {
        for m in &s.mounts {
            if m.kind != Kind::Data {
                continue;
            }
            let path = root.join(&m.source);
            let exists = path
                .try_exists()
                .map_err(|_| "Cannot inspect existing app data folder")?;
            if !exists {
                continue;
            }
            let owned_by_same = current_mounts
                .get(key)
                .is_some_and(|folders| folders.contains(&m.source));
            if !owned_by_same {
                reuses.insert(m.source.clone());
            }
        }
    }
    Ok(reuses)
}

pub(super) fn prepare_folders(
    root_path: &Path,
    plan: &Plan,
    current_mounts: &BTreeMap<String, BTreeSet<String>>,
) -> Result<()> {
    let reuses = retained_reuses(root_path, &plan.stack, current_mounts)?;
    let missing = reuses
        .iter()
        .filter(|f| !plan.confirmed_reuse.contains(*f))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!("{RETAINED}{}", missing.join(", ")));
    }
    let root = crate::safe_fs::open_dir(root_path).map_err(|_| "Unsafe data path")?;
    for (key, s) in &plan.stack.services {
        let uid = plan.users[key];
        for m in &s.mounts {
            if m.kind == Kind::Data {
                let folder = crate::safe_fs::ensure_dirs(&root, Path::new(&m.source), 0o700)
                    .map_err(|_| "Cannot create app folder")?;
                if plan.sets_owners(key) {
                    leave_owners(&folder)?;
                    continue;
                }
                // What a privileged service left can belong to anybody.
                let sure = plan.kept.is_empty();
                own_contents(&folder, uid, s.privileged, sure)?;
                crate::safe_fs::own(&folder, uid, uid, 0o700)
                    .map_err(|_| "Cannot set app ownership")?;
            }
        }
    }
    Ok(())
}

/// A service that sets the owners itself keeps them. Only the mark that the
/// folder belongs to one of the server's app users goes, so that everything
/// changes owner when a service without this right gets the folder back.
fn leave_owners(folder: &OwnedFd) -> Result<()> {
    let owner = nix::sys::stat::fstat(folder)
        .map_err(|_| "Folder unavailable")?
        .st_uid;
    if APP_USERS.contains(&owner) {
        crate::safe_fs::own(folder, 0, 0, 0o700).map_err(|_| "Cannot set app ownership")?;
    }
    Ok(())
}

/// Gives everything in a folder to the service that takes it over. With `sure`, the folder's own
/// owner tells that this was done. The folder itself changes last, so a second try finishes an
/// interrupted one. A privileged service can do this itself and may keep files of several users.
fn own_contents(folder: &OwnedFd, uid: u32, privileged: bool, sure: bool) -> Result<()> {
    use std::os::fd::AsRawFd;
    let owner = nix::sys::stat::fstat(folder)
        .map_err(|_| "Folder unavailable")?
        .st_uid;
    if privileged || sure && owner == uid {
        return Ok(());
    }
    let path = format!("/proc/{}/fd/{}/.", std::process::id(), folder.as_raw_fd());
    let user = format!("{uid}:{uid}");
    command("chown", &["-R", "-P", "-h", "--", &user, &path]).map(drop)
}

// Remember the identity before applying limits so a failed quota operation
// can be retried without adopting another dataset by name.
pub(super) fn prepare(
    plan: &Plan,
    id: &str,
    current_mounts: &BTreeMap<String, BTreeSet<String>>,
) -> Result<()> {
    let data = &plan.storage;
    let (kind, uuid) = pool(&StateFiles::system(), &plan.stack.pool)?;
    if data.pool_uuid != uuid
        || storage_id(plan)? != id
        || !storage::mounted_exactly(&StateFiles::system(), &data.dataset, &data.root)
    {
        return Err("App data changed before initialization".into());
    }
    quota(
        &plan.storage,
        kind,
        u64::from(plan.stack.data_gib) << 30,
        true,
    )?;
    prepare_folders(Path::new(&data.root), plan, current_mounts)
}

fn check_no_nested_mounts(root: &Path, dataset: &str, mountinfo: &str) -> Result<()> {
    let snapshots = root.join(".zfs/snapshot");
    for line in mountinfo.lines() {
        let mut fields = line.split_whitespace();
        let mroot = fields.nth(3).ok_or("Mount table unavailable")?;
        let point = fields
            .next()
            .ok_or("Mount table unavailable")?
            .replace("\\040", " ")
            .replace("\\134", "\\");
        let p = Path::new(&point);
        if mroot == "/"
            && let Ok(snapshot) = p.strip_prefix(&snapshots)
            && snapshot.components().count() == 1
            && line.contains(&format!(" - zfs {dataset}@{} ", snapshot.display()))
        {
            continue;
        }
        if p.starts_with(root)
            && (p != root || mroot != "/" || !line.contains(&format!(" - zfs {dataset} ")))
        {
            return Err("Nested or unexpected mount under app data root".into());
        }
    }
    Ok(())
}

fn check_data_identity(root: (u64, u64), folder: (u64, u64)) -> Result<()> {
    if folder.0 != root.0 || folder.1 == root.1 {
        return Err("App data folder crossed a mount boundary".into());
    }
    Ok(())
}

/// Opens an app's data and keeps every other user of the server out. A program
/// that runs as root in its container can leave set-user-ID files there.
pub(super) fn close(root: &Path) -> Result<(File, (u64, u64))> {
    let opened = boundary::directory(root).map_err(|e| e.1)?;
    nix::sys::stat::fchmod(&opened.0, Mode::S_IRWXU).map_err(|_| "Cannot close app data")?;
    Ok(opened)
}

pub(super) fn verify(plan: &Plan, id: &str) -> Result<Vec<File>> {
    let (data, mut pins) = resolve(&plan.id, &plan.stack)?;
    if data != plan.storage
        || !storage::mounted_exactly(&StateFiles::system(), &data.dataset, &data.root)
        || storage_id(plan)? != id
    {
        return Err(refusal::STORAGE_CHANGED.into());
    }
    let root_path = Path::new(&data.root);
    let (root_file, root_id) = close(root_path)?;
    let mountinfo =
        std::fs::read_to_string("/proc/self/mountinfo").map_err(|_| "Mount table unavailable")?;
    check_no_nested_mounts(root_path, &data.dataset, &mountinfo)?;
    pins.push(root_file);
    let kind = pool(&StateFiles::system(), &plan.stack.pool)?.0;
    quota(
        &plan.storage,
        kind,
        plan.restore_limit
            .unwrap_or(u64::from(plan.stack.data_gib) << 30),
        false,
    )
    .or_else(|error| {
        let temporary = super::super::backup::cleaning_limit(&plan.id, root_path).ok_or(error)?;
        quota(&plan.storage, kind, temporary, false)
    })?;
    for (key, s) in &plan.stack.services {
        for (m, path) in s.mounts.iter().zip(&data.paths[key]) {
            if m.kind == Kind::Data {
                let (folder, folder_id) = boundary::directory(Path::new(path)).map_err(|e| e.1)?;
                check_data_identity(root_id, folder_id)?;
                let owner = folder.metadata().map_err(|_| "Folder unavailable")?.uid();
                if owner != plan.users[key] && !plan.sets_owners(key) {
                    return Err("App data ownership changed".into());
                }
                pins.push(folder);
            }
        }
    }
    Ok(pins)
}

pub(super) fn snapshot_name() -> Result<String> {
    crate::automation::scripts::id()
        .map(|id| format!("custom-{id}"))
        .map_err(|_| "Snapshot ID unavailable".into())
}
pub(super) fn snapshot(home: &str, data: &Storage, name: &str) -> Result<()> {
    match pool(&StateFiles::system(), home)?.0 {
        PoolKind::Zfs => {
            command("zfs", &["snapshot", &format!("{}@{name}", data.dataset)])?;
        }
        PoolKind::Btrfs => {
            let dest = format!("{POOL_ROOT}/{home}/.snapshots");
            std::fs::create_dir_all(&dest).map_err(|_| "Cannot create snapshot folder")?;
            boundary::directory(Path::new(&dest)).map_err(|e| e.1)?;
            command(
                "btrfs",
                &[
                    "subvolume",
                    "snapshot",
                    "-r",
                    &data.root,
                    &format!("{dest}/{name}"),
                ],
            )?;
        }
        _ => return Err("Unsupported pool".into()),
    }
    Ok(())
}
pub(super) fn allocate(db: &State, id: &str, stack: &Stack) -> Result<BTreeMap<String, u32>> {
    let mut used: BTreeSet<u32> = db
        .apps
        .values()
        .flat_map(|x| x.plan.users.values().copied())
        .collect();
    let mut users = BTreeMap::new();
    for (key, s) in &stack.services {
        let uid = if s.root_user {
            0
        } else if let Some(old) = db
            .apps
            .get(id)
            .map(|r| &r.plan.users)
            .or_else(|| db.kept.get(id).map(|k| &k.users))
            .and_then(|users| users.get(key))
            .filter(|u| **u != 0)
        {
            *old
        } else {
            (APP_USERS.start.max(db.high_uid.saturating_add(1))..APP_USERS.end)
                .find(|u| {
                    !used.contains(u)
                        && matches!(
                            nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(*u)),
                            Ok(None)
                        )
                })
                .ok_or("No unused app user")?
        };
        used.insert(uid);
        users.insert(key.clone(), uid);
    }
    Ok(users)
}

// Confine the grant to the selected directory. Never recalculate the ACL
// mask, which could silently activate a different principal's permissions.
pub(super) fn share_access(plan: &Plan, key: &str, provision: bool) -> Result<()> {
    let uid = plan.users[key];
    let service = &plan.stack.services[key];
    for (m, source) in service.mounts.iter().zip(&plan.storage.paths[key]) {
        if m.kind != Kind::Share || uid == 0 {
            continue;
        }
        let (pin, identity) =
            boundary::check_share(&StateFiles::system(), Path::new(source)).map_err(|e| e.1)?;
        if Some(&identity) != plan.storage.identities.get(source) {
            return Err("Share identity changed".into());
        }
        use std::os::fd::AsRawFd;
        let path = format!("/proc/{}/fd/{}", std::process::id(), pin.as_raw_fd());
        let access = if m.read_only { "r-x" } else { "rwx" };
        let acl = format!("user:{uid}:{access}");
        if provision {
            command("setfacl", &["-n", "-m", &acl, "--", &path])?;
        }
        let effective = command("getfacl", &["-n", "-c", "-p", "--", &path])?;
        if !effective.lines().any(|line| line.trim() == acl) {
            return Err("The share ACL mask prevents the requested access".into());
        }
    }
    Ok(())
}

/// The bytes the data takes with its snapshots, and without them.
pub(super) fn size(home: &str, data: &Storage) -> Result<(u64, u64)> {
    let rows = match pool(&StateFiles::system(), home)?.0 {
        PoolKind::Zfs => command(
            "zfs",
            &["list", "-Hp", "-o", "used,referenced", &data.dataset],
        )?,
        _ => {
            let sub = command("btrfs", &["inspect-internal", "rootid", &data.root])?;
            // Only a pool that has had an app counts already.
            let rows = match command("btrfs", &["qgroup", "show", "--raw", "-r", &data.root]) {
                Ok(rows) => rows
                    .lines()
                    .find_map(|l| l.trim().strip_prefix(&format!("0/{sub} ")))
                    .map(str::to_owned),
                Err(_) => command(
                    "btrfs",
                    &["filesystem", "du", "--summarize", "--raw", &data.root],
                )?
                .lines()
                .last()
                .map(str::to_owned),
            };
            let all = rows
                .as_deref()
                .and_then(|row| row.split_whitespace().next())
                .ok_or("Data size unavailable")?;
            format!("{all} {all}")
        }
    };
    let mut fields = rows.split_whitespace().map(str::parse::<u64>);
    match (fields.next(), fields.next()) {
        (Some(Ok(used)), Some(Ok(data))) => Ok((used, data)),
        _ => Err("Data size unavailable".into()),
    }
}

/// What is needed to find an app's data again and to delete it.
pub(super) struct Held<'a> {
    pub pool: &'a str,
    pub data: &'a Storage,
    pub id: &'a str,
    pub own: BTreeSet<String>,
}
impl<'a> Held<'a> {
    pub(super) fn of(r: &'a Record) -> Self {
        Self {
            pool: &r.plan.stack.pool,
            data: &r.plan.storage,
            id: &r.storage_id,
            own: r.snapshots.iter().chain(&r.snapshot).cloned().collect(),
        }
    }
    pub(super) fn verify(&self) -> Result<()> {
        let root = Path::new(&self.data.root);
        if !storage::mounted_exactly(&StateFiles::system(), &self.data.dataset, &self.data.root)
            || identity(self.pool, self.data)? != self.id
        {
            return Err(refusal::STORAGE_CHANGED.into());
        }
        boundary::directory(root).map_err(|e| e.1)?;
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")
            .map_err(|_| "Mount table unavailable")?;
        check_no_nested_mounts(root, &self.data.dataset, &mountinfo)
    }
}

/// Refuses when another app was given a folder inside this data.
pub(super) fn check_unused(db: &State, id: &str, data: &Storage) -> Result<()> {
    let inside = |path: &String| {
        let path = Path::new(path);
        std::fs::canonicalize(path)
            .as_deref()
            .unwrap_or(path)
            .starts_with(&data.root)
    };
    let names: Vec<_> = db
        .apps
        .values()
        .filter(|r| r.plan.id != id && r.plan.storage.paths.values().flatten().any(inside))
        .map(|r| r.plan.stack.name.as_str())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(format!("{}{}", refusal::DATA_USED, names.join(", ")))
}

pub(super) fn gone(held: &Held) -> Result<bool> {
    let data = held.data;
    let (kind, uuid) = pool(&StateFiles::system(), held.pool)?;
    if uuid != data.pool_uuid {
        return Err(refusal::POOL_CHANGED.into());
    }
    if kind == PoolKind::Zfs {
        let list = command("zfs", &["list", "-H", "-o", "name", "-d", "1", held.pool])?;
        return Ok(!list.lines().any(|name| name == data.dataset));
    }
    Path::new(&data.root)
        .try_exists()
        .map(|exists| !exists)
        .map_err(|_| "App data root unreadable".into())
}

/// The snapshots to delete with a data set, from what `zfs list` says of it: name, holds and
/// clones. Refuses when something the server didn't make for this app would go too.
fn deletable(rows: &str, dataset: &str, own: &BTreeSet<String>) -> Result<Vec<String>> {
    let (mut found, mut foreign, mut children, mut held) = (vec![], vec![], vec![], vec![]);
    for row in rows.lines() {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap_or_default();
        let Some(snapshot) = name.strip_prefix(dataset).and_then(|n| n.strip_prefix('@')) else {
            if name != dataset && !name.starts_with(&format!("{dataset}#")) {
                children.push(name);
            }
            continue;
        };
        let (holds, clones) = (fields.next(), fields.next().unwrap_or_default());
        if !own.contains(snapshot) {
            foreign.push(snapshot);
        } else if holds != Some("0") || !matches!(clones, "" | "-") {
            held.push(snapshot);
        } else {
            found.push(snapshot.to_owned());
        }
    }
    for (names, words) in [
        (children, refusal::DATA_CHILDREN),
        (foreign, refusal::DATA_SNAPSHOTS),
        (held, refusal::DATA_HELD),
    ] {
        if !names.is_empty() {
            return Err(format!("{words}{}", names.join(", ")));
        }
    }
    Ok(found)
}

/// The snapshots the server took before changes of this app and still has.
/// Refuses when anything else depends on the app's data.
pub(super) fn own_snapshots(held: &Held) -> Result<Vec<String>> {
    let data = held.data;
    let kind = pool(&StateFiles::system(), held.pool)?.0;
    if kind == PoolKind::Zfs && !storage::mounted_at(&data.root) {
        // An attempt to delete it ended after the unmount.
        command("zfs", &["mount", &data.dataset])?;
    }
    held.verify()?;
    match kind {
        PoolKind::Zfs => {
            crate::replication::check_dataset_change(&data.dataset)
                .map_err(|_| refusal::DATA_COPIED)?;
            let rows = command(
                "zfs",
                &[
                    "list",
                    "-Hpr",
                    "-t",
                    "all",
                    "-o",
                    "name,userrefs,clones",
                    &data.dataset,
                ],
            )?;
            deletable(&rows, &data.dataset, &held.own)
        }
        PoolKind::Btrfs => {
            let nested = command("btrfs", &["subvolume", "list", "-o", &data.root])?;
            if !nested.is_empty() {
                let names: Vec<_> = nested
                    .lines()
                    .filter_map(|l| l.split_once(" path ").map(|(_, path)| path))
                    .collect();
                return Err(format!("{}{}", refusal::DATA_CHILDREN, names.join(", ")));
            }
            let folder = format!("{POOL_ROOT}/{}/.snapshots", held.pool);
            let name = data.dataset.rsplit('/').next().unwrap_or_default();
            let other = format!("{folder}/{name}");
            match std::fs::read_dir(other).map(Iterator::collect::<std::io::Result<Vec<_>>>) {
                Ok(Ok(rows)) if rows.is_empty() => {}
                Ok(Ok(rows)) => {
                    let names: Vec<_> = rows
                        .iter()
                        .map(|row| row.file_name().to_string_lossy().into_owned())
                        .collect();
                    return Err(format!("{}{}", refusal::DATA_SNAPSHOTS, names.join(", ")));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err("Snapshots unreadable".into()),
            }
            let mut found = vec![];
            let rows = match std::fs::read_dir(&folder) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
                rows => rows.map_err(|_| "Snapshots unreadable")?,
            };
            for row in rows {
                let row = row.map_err(|_| "Snapshots unreadable")?;
                let Ok(name) = row.file_name().into_string() else {
                    continue;
                };
                // Earlier versions noted only the newest one. No page shows
                // these, so what the file system says of them has to do.
                let unnoted = || -> Result<bool> {
                    Ok(name.strip_prefix("custom-").is_some_and(|id| {
                        id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
                    }) && subvolume(&format!("{folder}/{name}"), "Parent UUID:")?.as_deref()
                        == Some(held.id))
                };
                if held.own.contains(&name) || unnoted()? {
                    found.push(name);
                }
            }
            Ok(found)
        }
        _ => Err("Unsupported app storage".into()),
    }
}

fn destroy(kind: PoolKind, held: &Held, snapshots: &[String]) -> Result<()> {
    let data = held.data;
    if kind == PoolKind::Zfs {
        for name in snapshots {
            command("zfs", &["destroy", &format!("{}@{name}", data.dataset)])?;
        }
        return command("zfs", &["destroy", &data.dataset]).map(drop);
    }
    for name in snapshots {
        let path = format!("{POOL_ROOT}/{}/.snapshots/{name}", held.pool);
        command("btrfs", &["subvolume", "delete", &path])?;
    }
    let last = ["subvolume", "delete", "--commit-after", &data.root];
    command("btrfs", &last).map(drop)
}

/// Deletes the data and the snapshots taken before changes. A second call
/// finishes what the first one left.
pub(super) fn delete_data(held: &Held) -> Result<()> {
    let data = held.data;
    let state = StateFiles::system();
    if !gone(held)? {
        let kind = pool(&state, held.pool)?.0;
        let snapshots = own_snapshots(held)?;
        // Fails while a folder is open somewhere, with nothing deleted yet.
        if kind == PoolKind::Zfs {
            command("zfs", &["unmount", &data.dataset]).map_err(|_| refusal::DATA_OPEN)?;
        }
        destroy(kind, held, &snapshots).map_err(|_| {
            if kind == PoolKind::Zfs {
                let _ = command("zfs", &["mount", &data.dataset]);
            }
            refusal::DATA_LEFT
        })?;
        if !gone(held)? {
            return Err(refusal::DATA_LEFT.into());
        }
    }
    state
        .update_durable(|s| {
            for pool in &mut s.pools {
                pool.datasets.retain(|d| d != &data.dataset);
            }
            s.snapshot_policies.remove(&data.dataset);
            Ok(())
        })
        .map_err(|_| "Cannot update dataset inventory".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_goes_only_with_snapshots_the_server_took_for_it() {
        let own = BTreeSet::from(["custom-1".to_owned(), "custom-2".to_owned()]);
        let plan = |rows: &[&str]| {
            deletable(
                &["tank/app\t-\t-", &rows.join("\n")].join("\n"),
                "tank/app",
                &own,
            )
        };
        assert_eq!(
            plan(&["tank/app@custom-1\t0\t", "tank/app@custom-2\t0"]).unwrap(),
            ["custom-1", "custom-2"]
        );
        for (row, words) in [
            ("tank/app@custom-3\t0\t", refusal::DATA_SNAPSHOTS),
            ("tank/app@custom-1\t1\t", refusal::DATA_HELD),
            ("tank/app@custom-1\t0\ttank/copy", refusal::DATA_HELD),
            ("tank/app/inner\t-\t-", refusal::DATA_CHILDREN),
        ] {
            assert!(
                plan(&["tank/app@custom-2\t0\t", row])
                    .unwrap_err()
                    .starts_with(words)
            );
        }
    }

    #[test]
    fn mounts_and_retained_data_require_authorization() {
        let root = Path::new("/srv/pools/vault/app-custom-1");
        let zfs_ok = "101 20 0:50 / /srv/pools/vault/app-custom-1 rw - zfs vault/app-custom-1 rw\n";
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", zfs_ok).is_ok());
        let snapshot = "102 101 0:52 / /srv/pools/vault/app-custom-1/.zfs/snapshot/before rw - zfs vault/app-custom-1@before ro";
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", snapshot).is_ok());
        let foreign = snapshot.replace("app-custom-1@", "other@");
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", &foreign).is_err());

        let btrfs_root = Path::new("/srv/pools/fast/app-custom-1");
        let btrfs_ok = "102 20 0:51 / /srv/pools/fast rw - btrfs /dev/sda1 rw\n";
        assert!(check_no_nested_mounts(btrfs_root, "fast/app-custom-1", btrfs_ok).is_ok());

        let nested = format!(
            "{zfs_ok}103 101 0:99 /etc /srv/pools/vault/app-custom-1/web rw - ext4 /dev/vda1 rw\n"
        );
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", &nested).is_err());

        let bind_at_root =
            "104 20 0:50 /sub /srv/pools/vault/app-custom-1 rw - zfs vault/app-custom-1 rw\n";
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", bind_at_root).is_err());

        let foreign_at_root =
            "105 20 0:52 / /srv/pools/vault/app-custom-1 rw - zfs vault/other rw\n";
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", foreign_at_root).is_err());

        assert!(check_data_identity((50, 10), (50, 11)).is_ok());
        assert!(check_data_identity((50, 10), (51, 11)).is_err());
        assert!(check_data_identity((50, 10), (50, 10)).is_err());
        three_revision_retained_folder_requires_explicit_confirmation_before_chown();
    }

    fn three_revision_retained_folder_requires_explicit_confirmation_before_chown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cur_uid = std::fs::metadata(root).unwrap().uid();

        let make_stack = |svc: &str, mounts: Vec<enzimos_server_apps::custom::Mount>| -> Stack {
            serde_json::from_value(serde_json::json!({
                "version": 1,
                "name": "Example",
                "pool": "tank",
                "dataGib": 1,
                "services": {
                    svc: {
                        "image": "busybox:1.37",
                        "mounts": mounts,
                        "memoryMib": 128,
                        "pids": 64,
                        "cpus": 1,
                        "scratchMib": 32
                    }
                }
            }))
            .unwrap()
        };
        let make_plan = |stack: Stack, uid: u32, svc: &str, confirmed: BTreeSet<String>| -> Plan {
            Plan {
                restore_limit: None,
                policy: 1,
                id: "c123".into(),
                previous: String::new(),
                stack,
                images: BTreeMap::new(),
                users: BTreeMap::from([(svc.into(), uid)]),
                storage: Storage {
                    pool_uuid: "u".into(),
                    dataset: "tank/app-c123".into(),
                    root: root.to_string_lossy().into_owned(),
                    paths: BTreeMap::new(),
                    identities: BTreeMap::new(),
                },
                parent: None,
                secret_versions: BTreeMap::new(),
                confirmed_reuse: confirmed,
                kept: String::new(),
                root_capabilities: false,
            }
        };

        let rev1_stack = make_stack(
            "web",
            vec![enzimos_server_apps::custom::Mount {
                kind: Kind::Data,
                source: "uploads".into(),
                target: "/uploads".into(),
                read_only: false,
            }],
        );
        let rev1_plan = make_plan(rev1_stack.clone(), cur_uid, "web", BTreeSet::new());
        let empty = BTreeMap::new();
        assert!(
            retained_reuses(root, &rev1_stack, &empty)
                .unwrap()
                .is_empty()
        );
        prepare_folders(root, &rev1_plan, &empty).unwrap();
        let sentinel = root.join("uploads/sentinel.txt");
        std::fs::write(&sentinel, b"web-retained-data").unwrap();
        let dir_meta_before = std::fs::metadata(root.join("uploads")).unwrap();
        let file_meta_before = std::fs::metadata(&sentinel).unwrap();

        let rev2_stack = make_stack("web", vec![]);
        let rev2_plan = make_plan(rev2_stack.clone(), cur_uid, "web", BTreeSet::new());
        let rev1_mounts = owned_data_mounts(&rev1_stack);
        assert!(
            retained_reuses(root, &rev2_stack, &rev1_mounts)
                .unwrap()
                .is_empty()
        );
        prepare_folders(root, &rev2_plan, &rev1_mounts).unwrap();

        let rev3_stack = make_stack(
            "worker",
            vec![enzimos_server_apps::custom::Mount {
                kind: Kind::Data,
                source: "uploads".into(),
                target: "/work".into(),
                read_only: false,
            }],
        );
        let rev2_mounts = owned_data_mounts(&rev2_stack);
        let reuses = retained_reuses(root, &rev3_stack, &rev2_mounts).unwrap();
        assert_eq!(reuses, BTreeSet::from(["uploads".into()]));

        let rev3_unconfirmed = make_plan(
            rev3_stack.clone(),
            cur_uid.saturating_add(1),
            "worker",
            BTreeSet::new(),
        );
        let err = prepare_folders(root, &rev3_unconfirmed, &rev2_mounts).unwrap_err();
        assert!(err.contains("uploads") && err.contains("confirmation"));
        assert_eq!(
            std::fs::metadata(root.join("uploads")).unwrap().uid(),
            dir_meta_before.uid()
        );
        assert_eq!(
            std::fs::metadata(&sentinel).unwrap().uid(),
            file_meta_before.uid()
        );
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"web-retained-data");

        let rev3_confirmed = make_plan(
            rev3_stack,
            cur_uid,
            "worker",
            BTreeSet::from(["uploads".into()]),
        );
        prepare_folders(root, &rev3_confirmed, &rev2_mounts).unwrap();
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"web-retained-data");
    }
}
