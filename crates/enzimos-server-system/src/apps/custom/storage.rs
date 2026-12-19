use super::{Plan, Result, State};
use crate::apps::{Apps, boundary};
use crate::storage::{self, POOL_ROOT, state::StateFiles};
use enzimos_server_apps::custom::{Kind, Stack};
use enzimos_server_protocol::PoolKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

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
        .durable_checked()
        .map_err(|_| "Pool inventory unavailable")?;
    let p = durable
        .pools
        .iter()
        .find(|p| p.name == name && storage::valid_name(name))
        .ok_or("Unknown pool")?;
    let path = format!("{POOL_ROOT}/{name}");
    let uuid = match p.kind {
        PoolKind::Zfs => {
            if command("findmnt", &["-n", "-o", "SOURCE", "--mountpoint", &path])? != name {
                return Err("Pool not mounted".into());
            }
            command("zpool", &["get", "-H", "-o", "value", "guid", name])?
        }
        PoolKind::Btrfs => {
            let mounted = command("findmnt", &["-n", "-o", "UUID", "--mountpoint", &path])?;
            if mounted != p.uuid {
                return Err("Wrong pool mounted".into());
            }
            mounted
        }
        PoolKind::Array => return Err("Use a ZFS or btrfs pool".into()),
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
                    let meta = std::fs::metadata(&mount.source).map_err(|_| "Missing host path")?;
                    identities.insert(mount.source.clone(), (meta.dev(), meta.ino()));
                    mount.source.clone()
                }
                Kind::Share => {
                    let share = shares
                        .iter()
                        .find(|s| s.name == mount.source)
                        .ok_or("Choose a managed share")?;
                    if share.read_only && !mount.read_only
                        || !storage::mounted_exactly(&state, &share.source, &share.path)
                    {
                        return Err("Share is read-only or unavailable".into());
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
    let root = &plan.storage.root;
    match pool(&StateFiles::system(), &plan.stack.pool)?.0 {
        PoolKind::Zfs => command(
            "zfs",
            &["get", "-Hp", "-o", "value", "guid", &plan.storage.dataset],
        ),
        PoolKind::Btrfs => command("btrfs", &["subvolume", "show", root])?
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("UUID:")
                    .map(|v| v.trim().to_owned())
            })
            .ok_or("Subvolume identity unavailable".into()),
        _ => Err("Unsupported pool".into()),
    }
}
fn quota(plan: &Plan, kind: PoolKind, create: bool) -> Result<()> {
    let data = &plan.storage;
    let bytes = (u64::from(plan.stack.data_gib) << 30).to_string();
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

pub(super) fn setup(plan: &Plan, existing: Option<&str>) -> Result<String> {
    let state = StateFiles::system();
    let apps = Apps::system(state.clone());
    let data = &plan.storage;
    let (_, uuid) = pool(&state, &plan.stack.pool)?;
    if data.pool_uuid != uuid {
        return Err("Pool changed".into());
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

// Remember the identity before applying limits so a failed quota operation
// can be retried without adopting another dataset by name.
pub(super) fn prepare(plan: &Plan, id: &str) -> Result<()> {
    let data = &plan.storage;
    let (kind, uuid) = pool(&StateFiles::system(), &plan.stack.pool)?;
    if data.pool_uuid != uuid
        || storage_id(plan)? != id
        || !storage::mounted_exactly(&StateFiles::system(), &data.dataset, &data.root)
    {
        return Err("App data changed before initialization".into());
    }
    quota(plan, kind, true)?;
    let root = crate::safe_fs::open_dir(Path::new(&data.root)).map_err(|_| "Unsafe data path")?;
    for (key, s) in &plan.stack.services {
        let uid = plan.users[key];
        for m in &s.mounts {
            if m.kind == Kind::Data {
                let folder = crate::safe_fs::ensure_dirs(&root, Path::new(&m.source), 0o700)
                    .map_err(|_| "Cannot create app folder")?;
                crate::safe_fs::own(&folder, uid, uid, 0o700)
                    .map_err(|_| "Cannot set app ownership")?;
            }
        }
    }
    Ok(())
}

fn check_no_nested_mounts(root: &Path, dataset: &str, mountinfo: &str) -> Result<()> {
    for line in mountinfo.lines() {
        let mut fields = line.split_whitespace();
        let mroot = fields.nth(3).ok_or("Mount table unavailable")?;
        let point = fields
            .next()
            .ok_or("Mount table unavailable")?
            .replace("\\040", " ")
            .replace("\\134", "\\");
        let p = Path::new(&point);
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

pub(super) fn verify(plan: &Plan, id: &str) -> Result<Vec<File>> {
    let (data, mut pins) = resolve(&plan.id, &plan.stack)?;
    if data != plan.storage
        || !storage::mounted_exactly(&StateFiles::system(), &data.dataset, &data.root)
        || storage_id(plan)? != id
    {
        return Err("Storage identity changed, review again".into());
    }
    let root_path = Path::new(&data.root);
    let (root_file, root_id) = boundary::directory(root_path).map_err(|e| e.1)?;
    let mountinfo =
        std::fs::read_to_string("/proc/self/mountinfo").map_err(|_| "Mount table unavailable")?;
    check_no_nested_mounts(root_path, &data.dataset, &mountinfo)?;
    pins.push(root_file);
    quota(
        plan,
        pool(&StateFiles::system(), &plan.stack.pool)?.0,
        false,
    )?;
    for (key, s) in &plan.stack.services {
        for (m, path) in s.mounts.iter().zip(&data.paths[key]) {
            if m.kind == Kind::Data {
                let (folder, folder_id) = boundary::directory(Path::new(path)).map_err(|e| e.1)?;
                check_data_identity(root_id, folder_id)?;
                if folder.metadata().map_err(|_| "Folder unavailable")?.uid() != plan.users[key] {
                    return Err("App data ownership changed".into());
                }
                pins.push(folder);
            }
        }
    }
    Ok(pins)
}

pub(super) fn snapshot(plan: &Plan) -> Result<String> {
    let name = format!(
        "custom-{}",
        crate::automation::scripts::id().map_err(|_| "Snapshot ID unavailable")?
    );
    match pool(&StateFiles::system(), &plan.stack.pool)?.0 {
        PoolKind::Zfs => {
            command(
                "zfs",
                &["snapshot", &format!("{}@{name}", plan.storage.dataset)],
            )?;
        }
        PoolKind::Btrfs => {
            let dest = format!("{POOL_ROOT}/{}/.snapshots", plan.stack.pool);
            std::fs::create_dir_all(&dest).map_err(|_| "Cannot create snapshot folder")?;
            boundary::directory(Path::new(&dest)).map_err(|e| e.1)?;
            command(
                "btrfs",
                &[
                    "subvolume",
                    "snapshot",
                    "-r",
                    &plan.storage.root,
                    &format!("{dest}/{name}"),
                ],
            )?;
        }
        _ => return Err("Unsupported pool".into()),
    }
    Ok(name)
}
pub(super) fn allocate(db: &State, id: &str, stack: &Stack) -> Result<BTreeMap<String, u32>> {
    let mut used: std::collections::BTreeSet<u32> = db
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
            .and_then(|r| r.plan.users.get(key))
            .filter(|u| **u != 0)
        {
            *old
        } else {
            (700000.max(db.high_uid.saturating_add(1))..800000)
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

pub(super) fn delete_data(plan: &Plan, id: &str) -> Result<()> {
    let _pins = verify(plan, id)?;
    let data = &plan.storage;
    let state = StateFiles::system();
    match pool(&state, &plan.stack.pool)?.0 {
        PoolKind::Zfs => {
            command("zfs", &["destroy", &data.dataset])
                .map_err(|_| "Data retained. Check for snapshots and child datasets first.")?;
        }
        PoolKind::Btrfs => {
            command("btrfs", &["subvolume", "delete", &data.root])?;
        }
        _ => return Err("Unsupported app storage".into()),
    }
    if Path::new(&data.root).try_exists().unwrap_or(true) {
        return Err("App data removal is unconfirmed".into());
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
    fn data_root_rejects_nested_and_foreign_mounts_and_device_crossings() {
        let root = Path::new("/srv/pools/vault/app-custom-1");
        let zfs_ok = "101 20 0:50 / /srv/pools/vault/app-custom-1 rw - zfs vault/app-custom-1 rw\n";
        assert!(check_no_nested_mounts(root, "vault/app-custom-1", zfs_ok).is_ok());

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
    }
}
