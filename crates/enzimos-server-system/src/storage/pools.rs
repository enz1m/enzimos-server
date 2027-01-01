//! Pools (ZFS or btrfs) built from empty disks, and datasets inside them.

use std::collections::BTreeSet;

use enzimos_server_protocol::{
    Dataset, DiskRole, Pool, PoolKind, PoolLayout, SnapshotPolicy, StorageDisk,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::state::{Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, set_aside, try_run, valid_name};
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
        if let Some(refused) = super::erase::given_to_vm(disk) {
            return Err(refused);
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

/// Oldest OpenZFS compatibility set with RAIDZ expansion (can be upgraded later, never downgraded).
pub const ZFS_FEATURES: &str = "compatibility=openzfs-2.3-linux";
/// Enabled at creation (cannot be added online); omits simple quotas which conflict with ordinary quotas.
pub const BTRFS_FEATURES: &str = "block-group-tree";
// Reserved end gap so nominally equal replacement disks still fit.
const BTRFS_GAP: u64 = 64 << 20;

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
                "-o",
                ZFS_FEATURES,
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
                "-O",
                BTRFS_FEATURES,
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

/// Every name a new pool can't have because something here uses it.
pub fn taken_names(durable: &Durable) -> BTreeSet<String> {
    let leaving = durable.leaving.iter().map(|l| &l.pool);
    let mut names: BTreeSet<String> = (durable.pools.iter().chain(leaving))
        .map(|p| p.name.clone())
        .collect();
    if let Some(listing) = try_run("zpool", &["list", "-H", "-o", "name"]) {
        names.extend(listing.lines().map(str::to_owned));
    }
    for entry in std::fs::read_dir(POOL_ROOT).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !super::closed::is_leftover(&name) {
            names.insert(name);
        }
    }
    names
}

pub fn check_name_free(durable: &Durable, name: &str) -> Result<(), Refusal> {
    if taken_names(durable).contains(name) {
        return Err(Refusal("name-taken", format!("a pool named {name} exists")));
    }
    Ok(())
}

pub fn check_name(name: &str) -> Result<(), Refusal> {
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
        check_name(name)?;
        let (kind, layout) = param_layout(params)?;
        let durable = self.state.durable_checked()?;
        check_name_free(&durable, name)?;
        let ids: Vec<String> = serde_json::from_value(params["disks"].clone())
            .map_err(|_| Refusal("request-invalid", "disks is a list of disk ids".into()))?;
        let inventory = inventory::gather(&durable)?;
        let disks = select_empty(&ids, &inventory)?;
        crate::vms::check_new_disks(&self.state, ids.iter().map(String::as_str))?;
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
            "vmPoolWarning":durable.vm_warning()?,"capacityBytes": capacity,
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
    durable.check_vm_warning(&plan["vmPoolWarning"])?;
    crate::vms::check_new_disks(state, disks.iter().map(|d| d.id.as_str()))?;
    let encrypted = plan["encrypted"] == true;
    let tpm_auto_unlock = plan["tpmAutoUnlock"] == true;
    if encrypted {
        super::encryption::check_secret_environment()?;
        if tpm_auto_unlock {
            super::encryption::tpm_seal_preconditions()?;
        }
    }
    // Rebuild commands from validated plan values rather than stored strings.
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
        match kind {
            PoolKind::Zfs => {
                pool_guid = super::pool_crypto::zfs_pool_guid(&name)?;
            }
            PoolKind::Btrfs => {
                let _ = try_run("udevadm", &["settle"]);
                uuid = run(
                    "command-failed",
                    "blkid",
                    &["-s", "UUID", "-o", "value", &disks[0].by_id],
                )?
                .trim()
                .to_owned();
                let devices: Vec<String> = disks.iter().map(|d| d.by_id.clone()).collect();
                super::mirror::mount_disks(&name, super::mirror::OPTIONS, &devices)?;
            }
            PoolKind::Array => {}
        }
    }
    if kind == PoolKind::Btrfs && layout == PoolLayout::Mirror {
        leave_gaps(&name);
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

/// Writes a unit so that a power cut leaves the old one or the new one.
pub fn write_unit(path: &str, contents: &str) -> Result<(), Refusal> {
    use std::io::Write;
    let write = || -> std::io::Result<()> {
        let dir = std::path::Path::new(path)
            .parent()
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(contents.as_bytes())?;
        file.as_file()
            .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        std::fs::File::open(dir)?.sync_all()
    };
    write().map_err(|e| Refusal("command-failed", format!("{path}: {e}")))
}

/// Removes what limited how long the start-up waits for a pool's disks.
pub fn forget_waits(pool: &str) {
    const DIR: &str = "/etc/systemd/system";
    let file = format!("50-enzimos-pool-{pool}.conf");
    for entry in std::fs::read_dir(DIR).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().ends_with(".device.d") {
            let _ = std::fs::remove_file(entry.path().join(&file));
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

/// The ID, size and device of each disk in `btrfs filesystem show --raw`.
/// A missing one has no device.
pub fn btrfs_devices(show: &str) -> Vec<(&str, u64, &str)> {
    show.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                ["devid", id, "size", size, "used", _, "path", ref path @ ..] => {
                    let path = path.first().filter(|p| p.starts_with("/dev/"));
                    let path = path.filter(|_| !line.contains("MISSING"));
                    Some((id, size.parse().ok()?, path.copied().unwrap_or("")))
                }
                _ => None,
            }
        })
        .collect()
}

/// Leaves [`BTRFS_GAP`] free on every disk of the mounted mirror. A replaced
/// disk keeps it, because Btrfs copies the size. The pool works without it.
pub fn leave_gaps(name: &str) {
    if let Err(e) = try_leave_gaps(name) {
        tracing::warn!(%e, pool = name, "cannot leave room at the end of the disks");
    }
}

fn try_leave_gaps(name: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{name}");
    let show = run(
        "command-failed",
        "btrfs",
        &["filesystem", "show", "--raw", &path],
    )?;
    for (id, size, device) in btrfs_devices(&show) {
        if device.is_empty() {
            continue;
        }
        let whole: u64 = run("command-failed", "blockdev", &["--getsize64", device])?
            .trim()
            .parse()
            .map_err(|_| Refusal("command-failed", format!("the size of {device}")))?;
        let wanted = whole.saturating_sub(BTRFS_GAP) & !0xffff;
        if size > wanted {
            let resize = format!("{id}:{wanted}");
            run(
                "command-failed",
                "btrfs",
                &["filesystem", "resize", &resize, &path],
            )?;
        }
    }
    Ok(())
}

/// Removes a pool's mount unit, so that only the server opens the pool. An
/// open pool stays open.
pub fn remove_unit(name: &str) -> Result<(), Refusal> {
    super::mirror::guard_binds(name)?;
    let path = format!("{POOL_ROOT}/{name}");
    let args = ["--path", "--suffix=mount", path.as_str()];
    let unit = run("command-failed", "systemd-escape", &args)?
        .trim()
        .to_owned();
    let _ = try_run("systemctl", &["disable", &unit]);
    let file = format!("/etc/systemd/system/{unit}");
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(Refusal("command-failed", format!("{file}: {e}")));
        }
        _ => {}
    }
    std::fs::File::open("/etc/systemd/system")
        .and_then(|dir| dir.sync_all())
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    run("command-failed", "systemctl", &["daemon-reload"]).map(|_| ())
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
        self.state.require_open(pool_name)?;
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
                state.require_open(&pool_name)?;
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
                        let out = run("command-failed", "btrfs", &["subvolume", "create", &path])?;
                        super::settle(None, std::path::Path::new(&path))?;
                        out
                    }
                    // An array's datasets are top-level folders of its merged view.
                    PoolKind::Array => {
                        std::fs::create_dir(&path)
                            .map_err(|e| Refusal("command-failed", e.to_string()))?;
                        // It can be made while a disk is missing, too.
                        super::settle(Some(pool), std::path::Path::new(&path))
                            .or_else(|e| (e.0 == "disk-missing").then_some(()).ok_or(e))?;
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
    // What files can use: the space the file system keeps for itself is
    // left out, so a pool with nothing left counts as full.
    let out = try_run("df", &["-B1", "--output=used,avail", path]).unwrap_or_default();
    let numbers: Vec<u64> = out
        .lines()
        .nth(1)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    match numbers[..] {
        [used, free] => (used + free, used),
        _ => (0, 0),
    }
}

/// Bytes used and left on the pool that holds `path`.
pub(crate) fn space(durable: &Durable, path: &str) -> Option<(u64, u64)> {
    let root = std::path::Path::new(path).strip_prefix(POOL_ROOT).ok()?;
    let name = root.iter().next()?.to_str()?;
    let pool = durable.pools.iter().find(|p| p.name == name)?;
    if pool.kind == PoolKind::Zfs {
        // A dataset's own figures leave out the rest of the pool.
        let out = try_run("zfs", &["list", "-H", "-p", "-o", "used,avail", name])?;
        let (used, free) = out.trim().split_once('\t')?;
        return Some((used.parse().ok()?, free.parse().ok()?));
    }
    let (size, used) = usage(&format!("{POOL_ROOT}/{name}"));
    (size > 0).then(|| (used, size.saturating_sub(used)))
}

/// The managed pools with their current state.
pub fn list(durable: &Durable) -> Vec<Pool> {
    list_with(durable, super::mirror::show)
}

pub(super) fn list_with(
    durable: &Durable,
    mut show: impl FnMut(&ManagedPool) -> Option<String>,
) -> Vec<Pool> {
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
            let (health, size_bytes, used_bytes, mut datasets): (_, _, _, Vec<Dataset>) = match pool
                .kind
            {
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
                    let listed = try_run(
                        "zfs",
                        &[
                            "list",
                            "-H",
                            "-p",
                            "-r",
                            "-t",
                            "filesystem",
                            "-o",
                            &format!("name,used,mountpoint,{}", set_aside::FORMER),
                            &pool.name,
                        ],
                    )
                    .unwrap_or_default();
                    let rows = listed.lines().map(|l| l.split('\t').collect::<Vec<_>>());
                    // The datasets below one that is set aside show its mark as well.
                    let marked = rows.clone().any(|f| f.len() == 4 && f[3] != "-");
                    let aside = marked
                        .then(|| set_aside::all(&pool.name).ok())
                        .flatten()
                        .unwrap_or_default();
                    let datasets = rows
                        .filter_map(|f| {
                            (f.len() == 4 && f[0] != pool.name && !super::replication_dataset(f[0]))
                                .then(|| Dataset {
                                    name: f[0].to_owned(),
                                    used_bytes: f[1].parse().unwrap_or(0),
                                    path: f[2].to_owned(),
                                    snapshot_policy: policy(f[0]),
                                    set_aside: aside.lines().any(|a| a == f[0]).then_some(true),
                                    folder: None,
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
                    let missing = !mounted && show(pool).is_some_and(|o| o.contains("missing"));
                    // Unmounted, the path is a folder on the system disk.
                    let (size, used) = if mounted { usage(&path) } else { (0, 0) };
                    let datasets = pool
                        .datasets
                        .iter()
                        .map(|name| Dataset {
                            name: name.clone(),
                            path: format!("{POOL_ROOT}/{name}"),
                            used_bytes: 0,
                            snapshot_policy: policy(name),
                            set_aside: None,
                            folder: None,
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
                            set_aside: None,
                            folder: None,
                        })
                        .collect();
                    (health, size, used, datasets)
                }
            };
            if ["online", "degraded"].contains(&health.as_str()) {
                let known: Vec<String> = datasets.iter().map(|d| d.name.clone()).collect();
                let folders = super::adopt::folders(durable, pool, &known);
                datasets.extend(folders.into_iter().map(|name| Dataset {
                    path: format!("{POOL_ROOT}/{name}"),
                    name,
                    used_bytes: 0,
                    snapshot_policy: SnapshotPolicy::default(),
                    set_aside: None,
                    folder: Some(true),
                }));
            }
            let (vdevs, activity) = if pool.kind == PoolKind::Zfs && health != "unavailable" {
                super::layout::vdevs(&pool.name)
            } else {
                (Vec::new(), None)
            };
            let health = if ["online", "degraded"].contains(&health.as_str())
                && super::unreadable::is(&pool.name)
            {
                "suspended".to_owned()
            } else if health == "online"
                && pool.kind == PoolKind::Zfs
                && super::zfs_return::catching_up(durable, pool, activity.as_deref())
            {
                "degraded".to_owned()
            } else {
                health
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
            let methods = super::pool_crypto::zfs_unlock_methods(pool);
            let tpm_auto_unlock = pool.tpm_auto_unlock && methods.is_none_or(|(_, tpm)| tpm);
            let lock_reason = if locked {
                Some(
                    if tpm_auto_unlock {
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
                tpm_auto_unlock: pool.encrypted.then_some(tpm_auto_unlock),
                passphrase: methods.map(|(passphrase, _)| passphrase.to_owned()),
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
                parity: pool.array.as_ref().map(|a| {
                    let record = durable.checks.get(&format!("{}/sync", pool.name));
                    super::array::parity_status(a, record.and_then(|r| r.last_ok))
                }),
                checks: Vec::new(),
                replaceable: Vec::new(),
                unproven_disk: None,
                older: None,
                adopted: pool.array.is_some() || pool.is_adopted_cache(),
                foreign: durable.foreign.contains(&pool.name).then_some(true),
                files_opened: super::file_rights::is_recorded(pool),
                replace_interrupted: false,
                not_restored: None,
                gone_files: None,
                second_copy: None,
                replaceable_min_bytes: None,
            }
        })
        .collect()
}

// Matches known managed ZFS pool by GUID and recorded disk IDs, never by name alone.
fn select_known_import<'a>(
    pool: &ManagedPool,
    scanned: &'a [super::import::ScannedPool],
    resolve_disk: &impl Fn(&str) -> Option<String>,
) -> Option<&'a super::import::ScannedPool> {
    if pool.kind != PoolKind::Zfs || pool.disks.is_empty() {
        return None;
    }
    let mut matched = scanned.iter().filter(|candidate| {
        if !matches!(candidate.state.as_str(), "ONLINE" | "DEGRADED")
            || candidate.guid.is_empty()
            || candidate.name != pool.name
            || candidate.devices.is_empty()
        {
            return false;
        }
        let resolved: Vec<Option<String>> = candidate
            .devices
            .iter()
            .map(|dev| resolve_disk(dev))
            .collect();
        if !pool.pool_guid.is_empty() {
            candidate.guid == pool.pool_guid
                && resolved.iter().flatten().any(|id| pool.disks.contains(id))
        } else {
            // Pools saved without a GUID still require every present member
            // to match a recorded disk identity.
            resolved
                .iter()
                .all(|id| id.as_ref().is_some_and(|id| pool.disks.contains(id)))
        }
    });
    let first = matched.next()?;
    matched.next().is_none().then_some(first)
}

const RECONNECT_SETTLE: std::time::Duration = std::time::Duration::from_secs(60);
const RECONNECT_RETRY: std::time::Duration = std::time::Duration::from_secs(600);
const RECONNECT_EARLY_RETRY: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Default)]
struct ReconnectState {
    pools: std::collections::BTreeMap<String, PoolPresence>,
}

struct PoolPresence {
    present: Vec<String>,
    changed_at: std::time::Instant,
    last_scan: Option<std::time::Instant>,
    scans: u8,
}

static RECONNECT_STATE: std::sync::LazyLock<std::sync::Mutex<ReconnectState>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(ReconnectState::default()));

// Waits 60s after presence changes on partial disks; backs off to 10 min after 3 quick tries.
fn plan_reconnect(
    state: &mut ReconnectState,
    offline: &[ManagedPool],
    present_disks: &std::collections::BTreeSet<String>,
    now: std::time::Instant,
) -> Vec<String> {
    let offline_names: std::collections::BTreeSet<&str> =
        offline.iter().map(|p| p.name.as_str()).collect();
    state
        .pools
        .retain(|name, _| offline_names.contains(name.as_str()));

    let mut ready = Vec::new();
    for pool in offline {
        let mut expected: Vec<&str> = pool.disks.iter().map(String::as_str).collect();
        expected.sort_unstable();
        expected.dedup();
        let present: Vec<String> = expected
            .iter()
            .filter(|id| present_disks.contains(**id))
            .map(|id| (*id).to_owned())
            .collect();
        if present.is_empty() {
            state.pools.remove(&pool.name);
            continue;
        }
        let all_present = present.len() == expected.len();
        let entry = state
            .pools
            .entry(pool.name.clone())
            .or_insert_with(|| PoolPresence {
                present: present.clone(),
                changed_at: now,
                last_scan: None,
                scans: 0,
            });
        if entry.present != present {
            entry.present = present;
            entry.changed_at = now;
            entry.last_scan = None;
            entry.scans = 0;
        }
        if !all_present && now.saturating_duration_since(entry.changed_at) < RECONNECT_SETTLE {
            continue;
        }
        let due = match entry.last_scan {
            None => true,
            // Device links can appear a moment after the disks themselves.
            Some(last) => {
                let wait = if entry.scans < 3 {
                    RECONNECT_EARLY_RETRY
                } else {
                    RECONNECT_RETRY
                };
                now.saturating_duration_since(last) >= wait
            }
        };
        if due {
            entry.last_scan = Some(now);
            entry.scans = entry.scans.saturating_add(1);
            ready.push(pool.name.clone());
        }
    }
    ready
}

/// Mounts what `zpool import` would have.
pub(super) fn mount_all(pool: &str) {
    let args = [
        "list",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-o",
        "canmount,mountpoint,name",
        pool,
    ];
    for line in try_run("zfs", &args).unwrap_or_default().lines() {
        let mut fields = line.split('\t');
        if let (Some("on"), Some(path), Some(name)) = (fields.next(), fields.next(), fields.next())
            && path.starts_with('/')
            && let Err(e) = run("mount-failed", "zfs", &["mount", name])
        {
            tracing::warn!(name, e = %e.1, "a folder of a reconnected pool can't be mounted");
        }
    }
}

/// Imports known ZFS pools whose disks are present again, and backfills
/// missing pool GUIDs for already-imported managed ZFS pools.
pub fn reconnect(state: &StateFiles) {
    crate::apps::models::reconcile(state);
    let durable = state.durable();
    let zfs_pools: Vec<ManagedPool> = durable
        .pools
        .iter()
        .filter(|p| p.kind == PoolKind::Zfs)
        .cloned()
        .collect();
    if zfs_pools.is_empty() {
        return;
    }
    let live: std::collections::BTreeMap<String, String> =
        try_run("zpool", &["list", "-H", "-p", "-o", "name,guid"])
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (name, guid) = line.split_once('\t')?;
                Some((name.trim().to_owned(), guid.trim().to_owned()))
            })
            .collect();

    let mut backfills: Vec<(String, String)> = Vec::new();
    let mut offline: Vec<ManagedPool> = Vec::new();
    for pool in zfs_pools {
        if let Some(guid) = live.get(&pool.name) {
            super::zfs_older::release(state, &pool.name);
            if pool.pool_guid.is_empty() && !guid.is_empty() {
                backfills.push((pool.name.clone(), guid.clone()));
            }
        } else if !super::health::pool_busy(&pool.name)
            && (pool.pool_guid.is_empty() || !live.values().any(|g| g == &pool.pool_guid))
        {
            offline.push(pool);
        }
    }
    if !backfills.is_empty() {
        let _ = state.update_durable(|s| {
            for (name, guid) in &backfills {
                if let Some(p) = s.pools.iter_mut().find(|p| &p.name == name)
                    && p.pool_guid.is_empty()
                {
                    p.pool_guid = guid.clone();
                }
            }
            Ok(())
        });
    }
    if offline.is_empty() {
        if let Ok(mut guard) = RECONNECT_STATE.lock() {
            guard.pools.clear();
        }
        return;
    }
    let disks = inventory::passive();
    // A disk that doesn't answer can keep the list away: that says nothing
    // about which disks are there.
    if disks.is_empty() {
        return;
    }
    let present_disks: std::collections::BTreeSet<String> =
        disks.iter().map(|d| d.id.clone()).collect();
    for pool in &offline {
        if !pool.disks.iter().any(|id| present_disks.contains(id)) {
            super::zfs_older::release(state, &pool.name);
        }
    }
    // ZFS looks for lasting names, which can come long after the disk. Then
    // the pool is tried at once.
    for disk in disks.iter().filter(|d| !super::silent::is(&d.name)) {
        super::mirror::announce(&disk.name);
    }
    // Its partitions can get theirs later than the disk.
    let named: std::collections::BTreeSet<String> = std::fs::read_dir("/dev/disk/by-id")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::canonicalize(e.path()).ok())
        .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .collect();
    let named_disks = disks
        .iter()
        .filter(|d| {
            super::silent::parts(&d.name)
                .iter()
                .filter(|name| name.starts_with(&d.name))
                .all(|name| named.contains(name))
        })
        .map(|d| d.id.clone())
        .collect();
    // A pool with a silent disk waits for it, and is tried at once when it is
    // back. After a while it is opened without it.
    let waits = |pool: &ManagedPool, silent: &std::collections::BTreeSet<String>| {
        let answering = disks.iter().filter(|d| !silent.contains(&d.name));
        super::silent::holds(pool, &answering.map(|d| d.id.clone()).collect())
    };
    let silent = super::silent::disks();
    let offline: Vec<ManagedPool> = offline.into_iter().filter(|p| !waits(p, &silent)).collect();
    let mut ready: std::collections::BTreeSet<String> = match RECONNECT_STATE.lock() {
        Ok(mut guard) => plan_reconnect(
            &mut guard,
            &offline,
            &named_disks,
            std::time::Instant::now(),
        )
        .into_iter()
        .collect(),
        Err(_) => return,
    };
    // Before the scan, which takes seconds for each pool with a missing disk.
    for pool in &offline {
        if ready.contains(&pool.name)
            && let Some(older) = super::zfs_older::check(&durable, pool)
        {
            super::zfs_older::hold(state, pool, &older);
            ready.remove(&pool.name);
        }
    }
    if ready.is_empty() {
        return;
    }
    let Some(scan_out) = super::silent::zpool_import_scan() else {
        return;
    };
    let scanned = super::import::parse_zpool_scan(&scan_out);
    if scanned.is_empty() {
        return;
    }
    let resolve_disk = |dev: &str| -> Option<String> {
        let path = if dev.starts_with('/') {
            dev.to_owned()
        } else {
            let by_id = format!("/dev/disk/by-id/{dev}");
            if std::path::Path::new(&by_id).exists() {
                by_id
            } else {
                format!("/dev/{dev}")
            }
        };
        let kernel = super::layout::kernel_disk(&path)?;
        disks
            .iter()
            .find(|d| d.name == kernel)
            .map(|d| d.id.clone())
    };

    let mut imported_any = false;
    for pool in offline.iter().filter(|p| ready.contains(&p.name)) {
        let Some(candidate) = select_known_import(pool, &scanned, &resolve_disk) else {
            continue;
        };
        let silent = super::silent::disks();
        if waits(pool, &silent) {
            continue;
        }
        // The pool can be deleted or released meanwhile, but not from here on.
        let Some(_claim) = super::health::claim_idle(&pool.name, "reconnect") else {
            continue;
        };
        let still_known = state.durable().pools.iter().any(|p| {
            p.name == pool.name
                && p.kind == PoolKind::Zfs
                && (p.pool_guid.is_empty() || p.pool_guid == candidate.guid)
        });
        if !still_known {
            continue;
        }
        let opened = match super::zfs_older::open(state, pool) {
            Ok(super::zfs_older::Opening::Unknown) => false,
            Ok(super::zfs_older::Opening::Open) => true,
            Ok(super::zfs_older::Opening::Closed(older)) => {
                super::zfs_older::hold(state, pool, &older);
                continue;
            }
            Err(e) => {
                tracing::error!(pool = pool.name, e = %e.1, "a pool stays closed");
                continue;
            }
        };
        super::silent::hide();
        let from = super::silent::import_from(&silent);
        let import = |options: &[&str]| {
            let mut args = vec!["import"];
            args.extend(from.iter().map(String::as_str));
            args.extend(options);
            args.push(&candidate.guid);
            try_run("zpool", &args).is_some()
        };
        let ok = if pool.encrypted {
            let imported = opened || import(&["-N"]);
            if imported
                && pool.tpm_auto_unlock
                && let Err(e) = super::pool_crypto::unlock_zfs_pool_tpm(state, pool)
            {
                tracing::warn!(pool = %pool.name, error = %e.1, "TPM unlock failed after pool reconnect");
            }
            imported
        } else if opened {
            mount_all(&pool.name);
            true
        } else {
            import(&["-o", "cachefile=/etc/zfs/zpool.cache"])
        };
        if ok {
            tracing::info!(pool = %pool.name, guid = %candidate.guid, "reconnected known ZFS pool");
            super::zfs_older::release(state, &pool.name);
            imported_any = true;
            if pool.pool_guid.is_empty() {
                let name = pool.name.clone();
                let guid = candidate.guid.clone();
                let _ = state.update_durable(|s| {
                    if let Some(p) = s.pools.iter_mut().find(|p| p.name == name)
                        && p.pool_guid.is_empty()
                    {
                        p.pool_guid = guid;
                    }
                    Ok(())
                });
            }
        }
    }
    if imported_any && let Err(e) = super::shares::apply(state) {
        tracing::warn!(error = %e.1, "cannot apply shares after pool reconnect");
    }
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
            silent: false,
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
                silent: false,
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
    fn reconnect_matches_recorded_identity_only() {
        let scan = super::super::import::parse_zpool_scan(
            "   pool: usb\n               id: 11111111111111111111\n            state: ONLINE\n           config:\n           \n           \tusb                          ONLINE\n           \t  scsi-usb1-part1            ONLINE\nerrors: No known data errors\ncomment: pool note\n           \n              pool: usb\n                id: 22222222222222222222\n             state: ONLINE\n            config:\n            \n            \tusb                          ONLINE\n            \t  scsi-foreign-part1         ONLINE\n            \n              pool: foreign\n                id: 33333333333333333333\n             state: ONLINE\n            config:\n            \n            \tforeign                      ONLINE\n            \t  scsi-other-part1           ONLINE\n",
        );
        let resolve = |dev: &str| match dev {
            "scsi-usb1-part1" => Some("serial-usb1".to_owned()),
            "scsi-foreign-part1" => Some("serial-foreign".to_owned()),
            "scsi-other-part1" => Some("serial-other".to_owned()),
            _ => None,
        };
        let known = ManagedPool {
            name: "usb".into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Single,
            disks: vec!["serial-usb1".into()],
            uuid: String::new(),
            datasets: Vec::new(),
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: "11111111111111111111".into(),
            luks_members: Vec::new(),
        };
        assert_eq!(
            select_known_import(&known, &scan, &resolve).map(|p| p.guid.as_str()),
            Some("11111111111111111111")
        );

        let wrong_guid = ManagedPool {
            pool_guid: "99999999999999999999".into(),
            ..known.clone()
        };
        assert!(select_known_import(&wrong_guid, &scan, &resolve).is_none());

        let no_guid_known_disk = ManagedPool {
            pool_guid: String::new(),
            ..known.clone()
        };
        assert_eq!(
            select_known_import(&no_guid_known_disk, &scan, &resolve).map(|p| p.guid.as_str()),
            Some("11111111111111111111")
        );

        let no_guid_wrong_disk = ManagedPool {
            pool_guid: String::new(),
            disks: vec!["serial-missing".into()],
            ..known.clone()
        };
        assert!(select_known_import(&no_guid_wrong_disk, &scan, &resolve).is_none());

        let mirror = ManagedPool {
            name: "mirror".into(),
            layout: PoolLayout::Mirror,
            disks: vec!["d1".into(), "d2".into()],
            ..known
        };
        let mut rstate = ReconnectState::default();
        let t0 = std::time::Instant::now();
        let empty = std::collections::BTreeSet::new();
        assert!(plan_reconnect(&mut rstate, std::slice::from_ref(&mirror), &empty, t0).is_empty());

        // Partial disk presence waits 60 s, tries three times, then slows down.
        let one: std::collections::BTreeSet<String> = ["d1".into()].into_iter().collect();
        for (secs, scans) in [
            (0, false),
            (59, false),
            (60, true),
            (70, false),
            (80, true),
            (100, true),
            (120, false),
            (699, false),
            (700, true),
        ] {
            let now = t0 + std::time::Duration::from_secs(secs);
            let ready = plan_reconnect(&mut rstate, std::slice::from_ref(&mirror), &one, now);
            assert_eq!(!ready.is_empty(), scans, "after {secs} s");
        }

        // When all recorded disks are present, scan immediately without waiting 60 s.
        let both: std::collections::BTreeSet<String> =
            ["d1".into(), "d2".into()].into_iter().collect();
        assert_eq!(
            plan_reconnect(
                &mut rstate,
                std::slice::from_ref(&mirror),
                &both,
                t0 + std::time::Duration::from_secs(710)
            ),
            vec!["mirror"]
        );
        assert!(
            plan_reconnect(
                &mut rstate,
                std::slice::from_ref(&mirror),
                &both,
                t0 + std::time::Duration::from_secs(720)
            )
            .is_empty()
        );
        assert!(
            plan_reconnect(
                &mut rstate,
                &[],
                &both,
                t0 + std::time::Duration::from_secs(730)
            )
            .is_empty()
        );
        assert!(rstate.pools.is_empty());
    }
}
