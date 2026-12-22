//! Pools (ZFS or btrfs) built from empty disks, and datasets inside them.

use enzimos_server_protocol::{
    Dataset, DiskRole, Pool, PoolKind, PoolLayout, SnapshotPolicy, StorageDisk,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::state::{Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// A disk as a plan names it. Every field is checked again before the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedDisk {
    pub id: String,
    pub by_id: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
}

impl PlannedDisk {
    pub fn of(disk: &StorageDisk) -> Self {
        Self {
            id: disk.disk.id.clone(),
            by_id: disk.by_id.clone(),
            model: disk.disk.model.clone(),
            serial: disk.disk.serial.clone(),
            size_bytes: disk.disk.size_bytes,
        }
    }
}

impl From<&super::import::ImportDisk> for PlannedDisk {
    fn from(d: &super::import::ImportDisk) -> Self {
        Self {
            id: d.id.clone(),
            by_id: d.by_id.clone(),
            model: d.model.clone(),
            serial: d.serial.clone(),
            size_bytes: d.size_bytes,
        }
    }
}

/// Finds each requested disk and checks that it may be written: empty, with
/// a stable device path.
pub fn select_empty(
    ids: &[String],
    inventory: &[StorageDisk],
) -> Result<Vec<PlannedDisk>, Refusal> {
    let mut out = Vec::new();
    for id in ids {
        if out.iter().any(|d: &PlannedDisk| &d.id == id) {
            return Err(Refusal("request-invalid", format!("{id} is listed twice")));
        }
        let disk = inventory
            .iter()
            .find(|d| &d.disk.id == id)
            .ok_or_else(|| Refusal("disk-not-found", id.clone()))?;
        if super::burnin::running(id) {
            return Err(Refusal(
                "disk-busy",
                format!(
                    "{} {} is being burned in",
                    disk.disk.model, disk.disk.serial
                ),
            ));
        }
        if disk.role != DiskRole::Empty {
            return Err(Refusal(
                "disk-not-empty",
                format!(
                    "{} {} ({}) is not empty; only empty disks can join a pool",
                    disk.disk.model, disk.disk.serial, id
                ),
            ));
        }
        if disk.by_id.is_empty() {
            return Err(Refusal(
                "disk-no-identity",
                format!("{id} has no stable device path"),
            ));
        }
        if disk.identity_shared {
            return Err(super::erase::shared_identity(disk));
        }
        out.push(PlannedDisk::of(disk));
    }
    Ok(out)
}

/// Checks that every planned disk is still the same disk and still empty.
pub fn check_identities(planned: &[PlannedDisk], inventory: &[StorageDisk]) -> Result<(), Refusal> {
    super::burnin::guard(planned.iter().map(|d| (d.id.as_str(), d.by_id.as_str())))?;
    for disk in planned {
        let current = inventory
            .iter()
            .find(|d| d.by_id == disk.by_id)
            .ok_or_else(|| Refusal("plan-stale", format!("{} is gone", disk.by_id)))?;
        if current.identity_shared {
            return Err(super::erase::shared_identity(current));
        }
        if PlannedDisk::of(current) != *disk {
            return Err(Refusal(
                "plan-stale",
                format!(
                    "{} changed: planned {} {} ({} bytes), now {} {} ({} bytes)",
                    disk.by_id,
                    disk.model,
                    disk.serial,
                    disk.size_bytes,
                    current.disk.model,
                    current.disk.serial,
                    current.disk.size_bytes
                ),
            ));
        }
        if current.role != DiskRole::Empty {
            return Err(Refusal(
                "plan-stale",
                format!("{} is no longer empty", disk.by_id),
            ));
        }
    }
    Ok(())
}

/// Usable capacity, before file system overhead.
pub fn capacity(kind: PoolKind, layout: PoolLayout, sizes: &[u64]) -> Result<u64, Refusal> {
    let n = sizes.len() as u64;
    let smallest = sizes.iter().copied().min().unwrap_or(0);
    let total: u64 = sizes.iter().sum();
    let bad = |need: &str| {
        Err(Refusal(
            "request-invalid",
            format!("{layout:?} needs {need}"),
        ))
    };
    match (kind, layout) {
        (PoolKind::Array, _) | (_, PoolLayout::Independent | PoolLayout::Snapraid) => Err(Refusal(
            "request-invalid",
            "arrays are adopted from another system, not created".into(),
        )),
        (_, PoolLayout::Single) if n == 1 => Ok(total),
        (_, PoolLayout::Single) => bad("exactly one disk"),
        (PoolKind::Zfs, PoolLayout::Mirror) if n >= 2 => Ok(smallest),
        // btrfs RAID1 keeps two copies of every block across all disks.
        (PoolKind::Btrfs, PoolLayout::Mirror) if n >= 2 => {
            Ok((total / 2).min(total - sizes.iter().copied().max().unwrap_or(0)))
        }
        (_, PoolLayout::Mirror) => bad("at least two disks"),
        (PoolKind::Zfs, PoolLayout::Raidz1) if n >= 3 => Ok((n - 1) * smallest),
        (PoolKind::Zfs, PoolLayout::Raidz1) => bad("at least three disks"),
        (PoolKind::Zfs, PoolLayout::Raidz2) if n >= 4 => Ok((n - 2) * smallest),
        (PoolKind::Zfs, PoolLayout::Raidz2) => bad("at least four disks"),
        (PoolKind::Btrfs, _) => Err(Refusal(
            "request-invalid",
            "btrfs pools are single or mirror".into(),
        )),
    }
}

/// The commands a pool creation runs, shown in the plan and then executed.
pub fn create_commands(
    kind: PoolKind,
    layout: PoolLayout,
    name: &str,
    disks: &[PlannedDisk],
) -> Vec<Vec<String>> {
    let path = format!("{POOL_ROOT}/{name}");
    let devices = disks.iter().map(|d| d.by_id.clone());
    match kind {
        PoolKind::Zfs => {
            // Without -f ZFS refuses disks of different sizes. The disks are
            // erased and checked before this runs.
            let mut zpool: Vec<String> = [
                "zpool",
                "create",
                "-f",
                "-o",
                "ashift=12",
                "-o",
                "autoexpand=on",
                "-O",
                "compression=lz4",
                "-O",
                "atime=off",
                "-O",
                "xattr=sa",
                "-O",
                "acltype=posixacl",
                "-O",
                "dnodesize=auto",
                "-m",
                &path,
                name,
            ]
            .map(String::from)
            .into();
            match layout {
                PoolLayout::Single => {}
                PoolLayout::Mirror => zpool.push("mirror".into()),
                PoolLayout::Raidz1 => zpool.push("raidz1".into()),
                PoolLayout::Raidz2 => zpool.push("raidz2".into()),
                PoolLayout::Independent | PoolLayout::Snapraid => {}
            }
            zpool.extend(devices);
            vec![zpool]
        }
        PoolKind::Btrfs => {
            let profile = if layout == PoolLayout::Mirror {
                ["raid1", "raid1"]
            } else {
                ["single", "dup"]
            };
            let mut mkfs: Vec<String> = [
                "mkfs.btrfs",
                "-q",
                "-L",
                name,
                "-d",
                profile[0],
                "-m",
                profile[1],
            ]
            .map(String::from)
            .into();
            mkfs.extend(devices);
            vec![mkfs]
        }
        PoolKind::Array => Vec::new(),
    }
}

/// The size every disk of a group is used up to, when they differ.
pub fn uneven(kind: PoolKind, sizes: &[u64]) -> Option<u64> {
    let smallest = *sizes.iter().min()?;
    (kind == PoolKind::Zfs && sizes.iter().any(|s| *s != smallest)).then_some(smallest)
}

/// Lets ZFS check a `zpool create` or `zpool add` without changing anything,
/// so whatever it refuses is known before a disk is erased.
pub fn rehearse(command: &[String]) -> Result<(), Refusal> {
    match command {
        [zpool, verb, rest @ ..] if zpool == "zpool" => {
            let mut args = vec![verb.as_str(), "-n"];
            args.extend(rest.iter().map(String::as_str));
            run("request-invalid", "zpool", &args).map(drop)
        }
        _ => Ok(()),
    }
}

fn check_name_free(durable: &Durable, name: &str) -> Result<(), Refusal> {
    if durable.pools.iter().any(|p| p.name == name)
        || try_run("zpool", &["list", "-H", "-o", "name"])
            .is_some_and(|l| l.lines().any(|p| p == name))
        || std::path::Path::new(POOL_ROOT).join(name).exists()
    {
        return Err(Refusal("name-taken", format!("a pool named {name} exists")));
    }
    Ok(())
}

fn param_layout(params: &Value) -> Result<(PoolKind, PoolLayout), Refusal> {
    let kind = serde_json::from_value(params["kind"].clone())
        .map_err(|_| Refusal("request-invalid", "kind is zfs or btrfs".into()))?;
    let layout = serde_json::from_value(params["layout"].clone()).map_err(|_| {
        Refusal(
            "request-invalid",
            "layout is single, mirror, raidz1 or raidz2".into(),
        )
    })?;
    Ok((kind, layout))
}

fn exec(command: &[String]) -> Result<String, Refusal> {
    let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
    run("command-failed", &command[0], &args)
}

/// `pool-create`: `{kind, name, layout, disks: [id]}`.
pub struct PoolCreate {
    pub state: StateFiles,
}

impl Provider for PoolCreate {
    fn name(&self) -> &'static str {
        "pool-create"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        if !valid_name(name) {
            return Err(Refusal(
                "request-invalid",
                "pool names are lowercase letters, digits, - and _".into(),
            ));
        }
        if super::reserved_pool_name(name) {
            return Err(Refusal(
                "request-invalid",
                format!("{name} is a name ZFS keeps for itself; choose another"),
            ));
        }
        let (kind, layout) = param_layout(params)?;
        let durable = self.state.durable_checked()?;
        check_name_free(&durable, name)?;
        let ids: Vec<String> = serde_json::from_value(params["disks"].clone())
            .map_err(|_| Refusal("request-invalid", "disks is a list of disk ids".into()))?;
        let inventory = inventory::gather(&durable)?;
        let disks = select_empty(&ids, &inventory)?;
        crate::vms::refuse_vm_disks(&self.state, &ids)?;
        let sizes: Vec<u64> = disks.iter().map(|d| d.size_bytes).collect();
        let capacity = capacity(kind, layout, &sizes)?;
        let encrypted = params["encrypted"] == true;
        let tpm_auto_unlock = params["tpmAutoUnlock"] == true;
        let prep_id = params["prepId"].as_str().unwrap_or("").trim().to_owned();
        let prep_actor = params["prepActor"].as_str().unwrap_or("").trim().to_owned();
        let prep_session = params["prepSession"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_owned();
        if encrypted {
            if kind == PoolKind::Array {
                return Err(Refusal(
                    "unsupported",
                    "encryption is supported for ZFS and btrfs pools".into(),
                ));
            }
            if prep_id.is_empty() {
                return Err(Refusal(
                    "confirmation-required",
                    "prepare and confirm a recovery key before creating an encrypted pool".into(),
                ));
            }
            if tpm_auto_unlock {
                super::encryption::tpm_seal_preconditions()?;
            }
        }
        let commands = create_commands(kind, layout, name, &disks);
        commands.iter().try_for_each(|c| rehearse(c))?;
        Ok(json!({
            "kind": kind,
            "name": name,
            "layout": layout,
            "path": format!("{POOL_ROOT}/{name}"),
            "capacityBytes": capacity,
            "usedPerDiskBytes": uneven(kind, &sizes),
            "contents": super::erase::review(&disks)?,
            "disks": disks,
            "encrypted": encrypted,
            "tpmAutoUnlock": tpm_auto_unlock,
            "prepId": if encrypted { Value::String(prep_id) } else { Value::Null },
            "prepActor": if encrypted { Value::String(prep_actor) } else { Value::Null },
            "prepSession": if encrypted { Value::String(prep_session) } else { Value::Null },
            "commands": commands,
            "erases": "Everything on these disks is replaced by the new pool.",
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || create_pool(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn create_pool(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let name = param_str(plan, "name")?.to_owned();
    let (kind, layout) = param_layout(plan)?;
    let disks: Vec<PlannedDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    progress("checking-disks");
    let durable = state.durable_checked()?;
    check_name_free(&durable, &name)?;
    let inventory = inventory::gather(&durable)?;
    check_identities(&disks, &inventory)?;
    crate::vms::refuse_vm_disks(
        state,
        &disks.iter().map(|d| d.id.clone()).collect::<Vec<_>>(),
    )?;
    let encrypted = plan["encrypted"] == true;
    let tpm_auto_unlock = plan["tpmAutoUnlock"] == true;
    if encrypted {
        super::encryption::check_secret_environment()?;
        if tpm_auto_unlock {
            super::encryption::tpm_seal_preconditions()?;
        }
    }
    // The commands come from the checked plan values, not from the stored
    // command list, so a tampered record cannot run anything else.
    let commands = create_commands(kind, layout, &name, &disks);
    commands.iter().try_for_each(|c| rehearse(c))?;
    let pending_secret = if encrypted {
        let prep_id = plan["prepId"].as_str().unwrap_or("");
        let prep_actor = plan["prepActor"].as_str().unwrap_or("");
        let prep_session = plan["prepSession"].as_str().unwrap_or("");
        Some(super::encryption::PENDING_SECRETS.consume(prep_id, prep_actor, prep_session)?)
    } else {
        None
    };

    let mut changes = super::erase::Changes::default();
    let prepared = super::erase::erase_all(plan, &disks, &mut changes)?;
    progress("creating");
    let mut uuid = String::new();
    let mut pool_guid = String::new();
    let mut luks_members = Vec::new();
    if let Some(secret) = pending_secret {
        match kind {
            PoolKind::Zfs => {
                let (guid, _) = super::erase::handoff(&prepared, || {
                    super::pool_crypto::create_encrypted_zfs(
                        &name,
                        layout,
                        &disks,
                        &secret.recovery_key,
                        secret.passphrase.as_deref(),
                        tpm_auto_unlock,
                    )
                })
                .map_err(|e| changes.fail(e))?;
                pool_guid = guid;
            }
            PoolKind::Btrfs => {
                let (btrfs_uuid, members) = super::erase::handoff(&prepared, || {
                    super::pool_crypto::create_encrypted_btrfs(
                        &name,
                        layout,
                        &disks,
                        &secret.recovery_key,
                        secret.passphrase.as_deref(),
                        tpm_auto_unlock,
                    )
                })
                .map_err(|e| changes.fail(e))?;
                uuid = btrfs_uuid;
                luks_members = members;
            }
            PoolKind::Array => {
                return Err(Refusal(
                    "unsupported",
                    "encrypted arrays unsupported".into(),
                ));
            }
        }
    } else {
        super::erase::handoff(&prepared, || {
            commands.iter().try_for_each(|c| exec(c).map(|_| ()))
        })
        .map_err(|e| changes.fail(e))?;
        if kind == PoolKind::Btrfs {
            let _ = try_run("udevadm", &["settle"]);
            uuid = run(
                "command-failed",
                "blkid",
                &["-s", "UUID", "-o", "value", &disks[0].by_id],
            )?
            .trim()
            .to_owned();
            mount_btrfs(&name, &uuid)?;
        }
    }
    state.update_durable(|s| {
        s.pools.push(ManagedPool {
            name: name.clone(),
            kind,
            layout,
            disks: disks.iter().map(|d| d.id.clone()).collect(),
            uuid,
            datasets: Vec::new(),
            array: None,
            encrypted,
            tpm_auto_unlock,
            pool_guid,
            luks_members,
        });
        Ok(())
    })?;
    Ok(json!({ "pool": name, "path": format!("{POOL_ROOT}/{name}"), "encrypted": encrypted }))
}

/// Mounts a btrfs pool now and at every boot through a systemd mount unit.
pub fn mount_btrfs(name: &str, uuid: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{name}");
    let unit = run(
        "command-failed",
        "systemd-escape",
        &["--path", "--suffix=mount", &path],
    )?
    .trim()
    .to_owned();
    let contents = format!(
        "# Written by enzimOS Server for the pool {name}.\n[Unit]\nDescription=enzimOS Server pool {name}\n\n[Mount]\nWhat=/dev/disk/by-uuid/{uuid}\nWhere={path}\nType=btrfs\nOptions=noatime,compress=zstd:1\n\n[Install]\nWantedBy=local-fs.target\n"
    );
    std::fs::create_dir_all(&path).map_err(|e| Refusal("command-failed", e.to_string()))?;
    std::fs::write(format!("/etc/systemd/system/{unit}"), contents)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    run("command-failed", "systemctl", &["enable", "--now", &unit])?;
    Ok(())
}

fn dataset_quota(params: &Value, kind: &PoolKind) -> Result<Option<u64>, Refusal> {
    if params["quotaGiB"].is_null() {
        return Ok(None);
    }
    params["quotaGiB"]
        .as_u64()
        .filter(|n| *kind == PoolKind::Zfs && (1..=1_048_576).contains(n))
        .map(Some)
        .ok_or_else(|| {
            Refusal(
                "request-invalid",
                "Use a whole ZFS dataset quota between 1 and 1048576 GiB".into(),
            )
        })
}

#[test]
fn quota_is_optional_and_only_for_new_zfs_filesystems() {
    assert_eq!(dataset_quota(&json!({}), &PoolKind::Zfs).unwrap(), None);
    let params = json!({"quotaGiB":12});
    assert_eq!(dataset_quota(&params, &PoolKind::Zfs).unwrap(), Some(12));
    assert!(dataset_quota(&params, &PoolKind::Btrfs).is_err());
    for v in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("none"),
        json!(1048577),
    ] {
        assert!(dataset_quota(&json!({"quotaGiB":v}), &PoolKind::Zfs).is_err());
    }
}

/// `dataset-create`: `{pool, name, quotaGiB?}`.
pub struct DatasetCreate {
    pub state: StateFiles,
}

fn find_pool<'a>(durable: &'a Durable, name: &str) -> Result<&'a ManagedPool, Refusal> {
    durable
        .pools
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.to_owned()))
}

impl Provider for DatasetCreate {
    fn name(&self) -> &'static str {
        "dataset-create"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool_name = param_str(params, "pool")?;
        let name = param_str(params, "name")?;
        if !valid_name(name) {
            return Err(Refusal(
                "request-invalid",
                "dataset names are lowercase letters, digits, - and _".into(),
            ));
        }
        let durable = self.state.durable_checked()?;
        let pool = find_pool(&durable, pool_name)?;
        let full = format!("{pool_name}/{name}");
        if enzimos_server_vms::names::is_reserved_dataset(&full) {
            return Err(Refusal(
                "dataset-reserved",
                format!("{name} is kept for virtual machines; choose another name"),
            ));
        }
        let path = format!("{POOL_ROOT}/{full}");
        if pool.datasets.contains(&full) || std::path::Path::new(&path).exists() {
            return Err(Refusal("name-taken", format!("{full} exists")));
        }
        Ok(
            json!({ "pool": pool_name, "name": name, "dataset": full, "path": path, "kind": pool.kind, "quotaGiB":dataset_quota(params,&pool.kind)? }),
        )
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let full = param_str(&plan, "dataset")?.to_owned();
                let pool_name = param_str(&plan, "pool")?.to_owned();
                let name = param_str(&plan, "name")?;
                if !valid_name(name) || full != format!("{pool_name}/{name}") {
                    return Err(Refusal("plan-invalid", full));
                }
                let durable = state.durable_checked()?;
                let pool = find_pool(&durable, &pool_name)?;
                let quota = dataset_quota(&plan, &pool.kind)?;
                progress("creating");
                let path = format!("{POOL_ROOT}/{full}");
                match pool.kind {
                    PoolKind::Zfs => {
                        let out = match (quota, pool.encrypted) {
                            (Some(n), true) => run(
                                "command-failed",
                                "zfs",
                                &[
                                    "create",
                                    "-o",
                                    "canmount=noauto",
                                    "-o",
                                    &format!("quota={n}G"),
                                    &full,
                                ],
                            )?,
                            (None, true) => run(
                                "command-failed",
                                "zfs",
                                &["create", "-o", "canmount=noauto", &full],
                            )?,
                            (Some(n), false) => run(
                                "command-failed",
                                "zfs",
                                &["create", "-o", &format!("quota={n}G"), &full],
                            )?,
                            (None, false) => run("command-failed", "zfs", &["create", &full])?,
                        };
                        if pool.encrypted {
                            run("mount-failed", "zfs", &["mount", &full])?;
                        }
                        out
                    }
                    PoolKind::Btrfs => {
                        run("command-failed", "btrfs", &["subvolume", "create", &path])?
                    }
                    // An array's datasets are top-level folders of its merged view.
                    PoolKind::Array => {
                        std::fs::create_dir(&path)
                            .map_err(|e| Refusal("command-failed", e.to_string()))?;
                        String::new()
                    }
                };
                state.update_durable(|s| {
                    if let Some(pool) = s.pools.iter_mut().find(|p| p.name == pool_name) {
                        pool.datasets.push(full.clone());
                    }
                    Ok(())
                })?;
                Ok(json!({ "dataset": full, "path": path }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Bytes total and used of a mounted file system.
fn usage(path: &str) -> (u64, u64) {
    let Some(out) = try_run("df", &["-B1", "--output=size,used", path]) else {
        return (0, 0);
    };
    let numbers: Vec<u64> = out
        .lines()
        .nth(1)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    (
        numbers.first().copied().unwrap_or(0),
        numbers.get(1).copied().unwrap_or(0),
    )
}

/// The managed pools with their current state.
pub fn list(durable: &Durable) -> Vec<Pool> {
    durable
        .pools
        .iter()
        .map(|pool| {
            let path = format!("{POOL_ROOT}/{}", pool.name);
            let policy = |name: &str| {
                durable
                    .snapshot_policies
                    .get(name)
                    .copied()
                    .unwrap_or(SnapshotPolicy::default())
            };
            let (health, size_bytes, used_bytes, datasets) = match pool.kind {
                PoolKind::Zfs => {
                    let health = try_run("zpool", &["list", "-H", "-o", "health", &pool.name])
                        .unwrap_or_default();
                    // What files can use: parity and the special vdev's
                    // reserve are not space.
                    let space =
                        try_run("zfs", &["list", "-H", "-p", "-o", "used,avail", &pool.name])
                            .unwrap_or_default();
                    let space: Vec<u64> = space
                        .trim()
                        .split('\t')
                        .filter_map(|n| n.parse().ok())
                        .collect();
                    let fields = [
                        health.trim().to_owned(),
                        space.iter().sum::<u64>().to_string(),
                        space.first().copied().unwrap_or(0).to_string(),
                    ];
                    let fields: Vec<&str> = if health.trim().is_empty() {
                        Vec::new()
                    } else {
                        fields.iter().map(String::as_str).collect()
                    };
                    let datasets = try_run(
                        "zfs",
                        &[
                            "list",
                            "-H",
                            "-p",
                            "-r",
                            "-t",
                            "filesystem",
                            "-o",
                            "name,used,mountpoint",
                            &pool.name,
                        ],
                    )
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| {
                        let f: Vec<&str> = l.split('\t').collect();
                        (f.len() == 3 && f[0] != pool.name).then(|| Dataset {
                            name: f[0].to_owned(),
                            used_bytes: f[1].parse().unwrap_or(0),
                            path: f[2].to_owned(),
                            snapshot_policy: policy(f[0]),
                        })
                    })
                    .collect();
                    (
                        fields
                            .first()
                            .map_or("unavailable".to_owned(), |h| h.to_lowercase()),
                        fields.get(1).and_then(|n| n.parse().ok()).unwrap_or(0),
                        fields.get(2).and_then(|n| n.parse().ok()).unwrap_or(0),
                        datasets,
                    )
                }
                PoolKind::Btrfs => {
                    let mounted = try_run("findmnt", &["-n", "-o", "TARGET", &path]).is_some();
                    // A mirror with a disk gone does not mount by itself.
                    let missing = !mounted
                        && try_run("btrfs", &["filesystem", "show", &pool.uuid])
                            .is_some_and(|o| o.contains("missing"));
                    let (size, used) = usage(&path);
                    let datasets = pool
                        .datasets
                        .iter()
                        .map(|name| Dataset {
                            name: name.clone(),
                            path: format!("{POOL_ROOT}/{name}"),
                            used_bytes: 0,
                            snapshot_policy: policy(name),
                        })
                        .collect();
                    (
                        if mounted {
                            "online"
                        } else if missing {
                            "degraded"
                        } else {
                            "unavailable"
                        }
                        .to_owned(),
                        size,
                        used,
                        datasets,
                    )
                }
                PoolKind::Array => {
                    let health = super::array::health(pool);
                    // Unmounted, the path is a folder on the system disk.
                    let (size, used) = if health == "unavailable" {
                        (0, 0)
                    } else {
                        usage(&path)
                    };
                    let datasets = super::array::folders(&pool.name)
                        .into_iter()
                        .map(|name| Dataset {
                            path: format!("{POOL_ROOT}/{name}"),
                            name,
                            used_bytes: 0,
                            snapshot_policy: SnapshotPolicy::default(),
                        })
                        .collect();
                    (health, size, used, datasets)
                }
            };
            let (vdevs, activity) = if pool.kind == PoolKind::Zfs && health != "unavailable" {
                super::layout::vdevs(&pool.name)
            } else {
                (Vec::new(), None)
            };
            let locked = if !pool.encrypted {
                false
            } else {
                match pool.kind {
                    PoolKind::Zfs => try_run(
                        "zfs",
                        &["get", "-H", "-o", "value", "keystatus", &pool.name],
                    )
                    .map(|v| v.trim() != "available")
                    .unwrap_or(true),
                    PoolKind::Btrfs => !super::mounted_at(&path),
                    PoolKind::Array => false,
                }
            };
            let lock_reason = if locked {
                Some(
                    if pool.tpm_auto_unlock {
                        "tpm-refused"
                    } else {
                        "manual-unlock-required"
                    }
                    .to_owned(),
                )
            } else {
                None
            };
            Pool {
                vdevs,
                activity,
                encrypted: pool.encrypted.then_some(true),
                tpm_auto_unlock: pool.encrypted.then_some(pool.tpm_auto_unlock),
                locked: locked.then_some(true),
                lock_reason,
                name: pool.name.clone(),
                kind: pool.kind,
                layout: pool.layout,
                health,
                size_bytes,
                used_bytes,
                path,
                disks: {
                    let mut seen = std::collections::HashSet::new();
                    pool.disks
                        .iter()
                        .filter(|id| seen.insert((*id).clone()))
                        .cloned()
                        .collect()
                },
                datasets,
                parity: pool.array.as_ref().map(super::array::parity_status),
                checks: Vec::new(),
                replaceable: Vec::new(),
                replaceable_min_bytes: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth};

    fn storage_disk(id: &str, serial: &str, size: u64, role: DiskRole) -> StorageDisk {
        StorageDisk {
            disk: Disk {
                name: id.into(),
                id: id.into(),
                model: "QEMU HARDDISK".into(),
                serial: serial.into(),
                size_bytes: size,
                rotational: true,
                transport: "virtio".into(),
                health: DiskHealth::Unknown,
                health_notes: vec![],
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role,
            by_id: format!("/dev/disk/by-id/virtio-{serial}"),
            identity_shared: false,
        }
    }

    #[test]
    fn only_empty_disks_with_identities_are_selected() {
        let inventory = vec![
            storage_disk("a", "A1", 10, DiskRole::Empty),
            storage_disk(
                "b",
                "B1",
                10,
                DiskRole::UnraidData {
                    filesystem: "xfs".into(),
                    encrypted: false,
                    unlocked: String::new(),
                },
            ),
            StorageDisk {
                by_id: String::new(),
                identity_shared: false,
                ..storage_disk("c", "C1", 10, DiskRole::Empty)
            },
        ];
        assert_eq!(
            select_empty(&["a".into()], &inventory).unwrap()[0].serial,
            "A1"
        );
        assert_eq!(
            select_empty(&["b".into()], &inventory).unwrap_err().0,
            "disk-not-empty"
        );
        assert_eq!(
            select_empty(&["c".into()], &inventory).unwrap_err().0,
            "disk-no-identity"
        );
        assert_eq!(
            select_empty(&["x".into()], &inventory).unwrap_err().0,
            "disk-not-found"
        );
        assert_eq!(
            select_empty(&["a".into(), "a".into()], &inventory)
                .unwrap_err()
                .0,
            "request-invalid"
        );
    }

    #[test]
    fn a_changed_serial_or_size_makes_the_plan_stale() {
        let before = vec![
            storage_disk("a", "A1", 10, DiskRole::Empty),
            storage_disk("b", "B1", 10, DiskRole::Empty),
        ];
        let planned = select_empty(&["a".into(), "b".into()], &before).unwrap();
        assert!(check_identities(&planned, &before).is_ok());
        // Same device path, different disk behind it.
        let mut swapped = before.clone();
        swapped[1].disk.serial = "B2".into();
        assert_eq!(
            check_identities(&planned, &swapped).unwrap_err().0,
            "plan-stale"
        );
        let mut resized = before.clone();
        resized[0].disk.size_bytes = 11;
        assert_eq!(
            check_identities(&planned, &resized).unwrap_err().0,
            "plan-stale"
        );
        let mut used = before.clone();
        used[0].role = DiskRole::PlainData {
            filesystem: "ext4".into(),
            label: String::new(),
        };
        assert_eq!(
            check_identities(&planned, &used).unwrap_err().0,
            "plan-stale"
        );
        assert_eq!(
            check_identities(&planned, &before[..1]).unwrap_err().0,
            "plan-stale"
        );
    }

    #[test]
    fn capacities_and_layout_limits() {
        use PoolKind::*;
        use PoolLayout::*;
        assert_eq!(capacity(Zfs, Mirror, &[4, 6]).unwrap(), 4);
        assert_eq!(capacity(Zfs, Raidz1, &[4, 4, 4]).unwrap(), 8);
        assert_eq!(capacity(Zfs, Raidz2, &[4, 4, 4, 4]).unwrap(), 8);
        assert_eq!(capacity(Btrfs, Mirror, &[4, 4]).unwrap(), 4);
        assert_eq!(capacity(Btrfs, Mirror, &[2, 8]).unwrap(), 2);
        assert_eq!(capacity(Zfs, Single, &[4]).unwrap(), 4);
        assert!(capacity(Zfs, Single, &[4, 4]).is_err());
        assert!(capacity(Zfs, Mirror, &[4]).is_err());
        assert!(capacity(Zfs, Raidz1, &[4, 4]).is_err());
        assert!(capacity(Zfs, Raidz2, &[4, 4, 4]).is_err());
        assert!(capacity(Btrfs, Raidz1, &[4, 4, 4]).is_err());
    }

    #[test]
    fn commands_use_stable_paths() {
        let disks = select_empty(
            &["a".into(), "b".into()],
            &[
                storage_disk("a", "A1", 10, DiskRole::Empty),
                storage_disk("b", "B1", 10, DiskRole::Empty),
            ],
        )
        .unwrap();
        let zfs = create_commands(PoolKind::Zfs, PoolLayout::Mirror, "tank", &disks);
        assert_eq!(zfs[0][..3], ["zpool", "create", "-f"]);
        assert_eq!(uneven(PoolKind::Zfs, &[10, 10]), None);
        assert_eq!(uneven(PoolKind::Zfs, &[20, 10]), Some(10));
        assert_eq!(uneven(PoolKind::Btrfs, &[20, 10]), None);
        assert!(zfs[0].ends_with(&[
            "mirror".into(),
            "/dev/disk/by-id/virtio-A1".into(),
            "/dev/disk/by-id/virtio-B1".into()
        ]));
        let btrfs = create_commands(PoolKind::Btrfs, PoolLayout::Mirror, "fast", &disks);
        assert!(btrfs[0].windows(2).any(|w| w == ["-d", "raid1"]));
    }
}
