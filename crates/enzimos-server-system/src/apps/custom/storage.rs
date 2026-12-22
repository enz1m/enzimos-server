use super::status::refusal;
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
        .workloads_checked()
        .map_err(|_| "Pool inventory unavailable")?;
    let p = durable
        .pools
        .iter()
        .find(|p| p.name == name && storage::valid_name(name))
        .ok_or(refusal::POOL_UNKNOWN)?;
    let path = format!("{POOL_ROOT}/{name}");
    let uuid = match p.kind {
        PoolKind::Zfs => {
            if command("findmnt", &["-n", "-o", "SOURCE", "--mountpoint", &path])? != name {
                return Err(refusal::POOL_NOT_MOUNTED.into());
            }
            command("zpool", &["get", "-H", "-o", "value", "guid", name])?
        }
        PoolKind::Btrfs => {
            let mounted = command("findmnt", &["-n", "-o", "UUID", "--mountpoint", &path])?;
            if mounted != p.uuid {
                return Err(refusal::POOL_WRONG.into());
            }
            mounted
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

pub(super) fn owned_data_mounts(
    stack: &Stack,
) -> BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for (key, s) in &stack.services {
        let folders = s
            .mounts
            .iter()
            .filter(|m| m.kind == Kind::Data)
            .map(|m| m.source.clone())
            .collect::<std::collections::BTreeSet<_>>();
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
    current_mounts: &BTreeMap<String, std::collections::BTreeSet<String>>,
) -> Result<std::collections::BTreeSet<String>> {
    let mut reuses = std::collections::BTreeSet::new();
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
    current_mounts: &BTreeMap<String, std::collections::BTreeSet<String>>,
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
                crate::safe_fs::own(&folder, uid, uid, 0o700)
                    .map_err(|_| "Cannot set app ownership")?;
            }
        }
    }
    Ok(())
}

// Remember the identity before applying limits so a failed quota operation
// can be retried without adopting another dataset by name.
pub(super) fn prepare(
    plan: &Plan,
    id: &str,
    current_mounts: &BTreeMap<String, std::collections::BTreeSet<String>>,
) -> Result<()> {
    let data = &plan.storage;
    let (kind, uuid) = pool(&StateFiles::system(), &plan.stack.pool)?;
    if data.pool_uuid != uuid
        || storage_id(plan)? != id
        || !storage::mounted_exactly(&StateFiles::system(), &data.dataset, &data.root)
    {
        return Err("App data changed before initialization".into());
    }
    quota(plan, kind, true)?;
    prepare_folders(Path::new(&data.root), plan, current_mounts)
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
        return Err(refusal::STORAGE_CHANGED.into());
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

    #[test]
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
        let make_plan = |stack: Stack,
                         uid: u32,
                         svc: &str,
                         confirmed: std::collections::BTreeSet<String>|
         -> Plan {
            Plan {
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
            }
        };

        // Revision 1: web installs with managed folder `uploads` and writes a sentinel file.
        let rev1_stack = make_stack(
            "web",
            vec![enzimos_server_apps::custom::Mount {
                kind: Kind::Data,
                source: "uploads".into(),
                target: "/uploads".into(),
                read_only: false,
            }],
        );
        let rev1_plan = make_plan(
            rev1_stack.clone(),
            cur_uid,
            "web",
            std::collections::BTreeSet::new(),
        );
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

        // Revision 2: intervening replacement drops the `uploads` mount.
        let rev2_stack = make_stack("web", vec![]);
        let rev2_plan = make_plan(
            rev2_stack.clone(),
            cur_uid,
            "web",
            std::collections::BTreeSet::new(),
        );
        let rev1_mounts = owned_data_mounts(&rev1_stack);
        assert!(
            retained_reuses(root, &rev2_stack, &rev1_mounts)
                .unwrap()
                .is_empty()
        );
        prepare_folders(root, &rev2_plan, &rev1_mounts).unwrap();

        // Revision 3 (unconfirmed): worker tries to mount `uploads` without confirmation.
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
        assert_eq!(reuses, std::collections::BTreeSet::from(["uploads".into()]));

        let rev3_unconfirmed = make_plan(
            rev3_stack.clone(),
            cur_uid.saturating_add(1),
            "worker",
            std::collections::BTreeSet::new(),
        );
        let err = prepare_folders(root, &rev3_unconfirmed, &rev2_mounts).unwrap_err();
        assert!(err.contains("uploads") && err.contains("confirmation"));
        // Verify owner and sentinel contents are completely unchanged.
        assert_eq!(
            std::fs::metadata(root.join("uploads")).unwrap().uid(),
            dir_meta_before.uid()
        );
        assert_eq!(
            std::fs::metadata(&sentinel).unwrap().uid(),
            file_meta_before.uid()
        );
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"web-retained-data");

        // Revision 3 (confirmed): explicit confirmation allows prepare_folders to proceed.
        let rev3_confirmed = make_plan(
            rev3_stack,
            cur_uid,
            "worker",
            std::collections::BTreeSet::from(["uploads".into()]),
        );
        prepare_folders(root, &rev3_confirmed, &rev2_mounts).unwrap();
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"web-retained-data");
    }
}
