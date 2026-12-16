//! Adopted arrays: an Unraid array taken over read-write. Its data disks keep
//! their own XFS or btrfs file systems, mounted under `/srv/arrays/NAME`, and
//! mergerfs merges them into the pool at `/srv/pools/NAME`. Their top-level
//! folders, Unraid's shares, become ordinary shares.
//!
//! Parity is a separate, explicit choice. Adoption never opens the old parity
//! disk, so until a parity mode is chosen the array is unprotected and the
//! old parity disk stays exactly as it was. Choosing SnapRAID erases that disk
//! and keeps SnapRAID parity on it.
//!
//! The mounts are systemd units, so the array comes back at every start
//! without this service.

use std::collections::BTreeMap;
use std::path::Path;

use enzimos_server_protocol::{ArrayParity, ImportKind, PoolKind, PoolLayout, ShareAccess};
use serde_json::{Value, json};

use super::import::{ImportDisk, candidates, check_import_identities};
use super::state::{ArrayConfig, ArrayDisk, ManagedPool, ShareConfig, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, shares, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

pub const ARRAY_ROOT: &str = "/srv/arrays";
const UNITS: &str = "/etc/systemd/system";
const SNAPRAID_CONF: &str = "/etc/snapraid.conf";
const SNAPRAID_STATE: &str = "/var/lib/enzimos-server-system/snapraid";
const SYNC_TIMER: &str = "enzimos-server-snapraid-sync.timer";
/// mergerfs places new files on the disk with the most free space.
const MERGERFS_OPTIONS: &str =
    "allow_other,cache.files=off,dropcacheonclose=true,category.create=mfs,moveonenospc=true";

/// The space mergerfs keeps free on each disk: 4 GiB, or a twentieth of the
/// smallest disk when that is less.
pub fn min_free(disks: &[ArrayDisk]) -> u64 {
    let smallest = disks.iter().map(|d| d.size_bytes).min().unwrap_or(0);
    (smallest / 20).min(4 << 30)
}

/// The top-level folders of an array's merged view: its datasets and shares.
pub fn folders(pool: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(format!("{POOL_ROOT}/{pool}"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| folder_name(n))
        .map(|n| format!("{pool}/{n}"))
        .collect();
    out.sort();
    out
}

/// A folder an Unraid share can come from: one path component, not hidden
/// and not a file system's own folder.
pub fn folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains('/')
        && name != "lost+found"
}

fn mounted(path: &str) -> bool {
    try_run("findmnt", &["-n", "-o", "TARGET", "--mountpoint", path]).is_some()
}

/// `online` with every disk and the merged view mounted, `degraded` when a
/// data disk is missing, `unavailable` without the merged view.
pub fn health(pool: &ManagedPool) -> String {
    let Some(array) = &pool.array else {
        return "unavailable".into();
    };
    if !mounted(&format!("{POOL_ROOT}/{}", pool.name)) {
        return "unavailable".into();
    }
    if array.disks.iter().all(|d| mounted(&d.mount)) {
        "online".into()
    } else {
        "degraded".into()
    }
}

/// The array's parity as the dashboard shows it.
pub fn parity_status(array: &ArrayConfig) -> ArrayParity {
    let last_sync = (array.parity_mode == "snapraid")
        .then(|| {
            std::fs::metadata(format!("{SNAPRAID_STATE}/snapraid.content"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
        })
        .flatten();
    ArrayParity {
        mode: array.parity_mode.clone(),
        disk: array.parity_disk.as_ref().map(|d| d.id.clone()),
        last_sync,
    }
}

/// The systemd mount unit for a path (`systemd-escape --path --suffix=mount`).
fn unit_name(path: &str) -> Result<String, Refusal> {
    Ok(run(
        "command-failed",
        "systemd-escape",
        &["--path", "--suffix=mount", path],
    )?
    .trim()
    .to_owned())
}

/// A disk's mount unit: its partition by its stable name.
pub fn disk_unit(device: &str, mount: &str, filesystem: &str) -> String {
    // nouuid: Unraid can leave XFS disks with the same file system UUID.
    let options = match filesystem {
        "xfs" => "nouuid,nodev,nosuid",
        _ => "nodev,nosuid",
    };
    format!(
        "# Written by enzimOS Server: a disk of an adopted array.\n\
         [Unit]\nDescription=Array disk {mount}\n\
         [Mount]\nWhat={device}\nWhere={mount}\nType={filesystem}\nOptions={options}\n\
         [Install]\nWantedBy=multi-user.target\n"
    )
}

/// The merged view's mount unit: needs every data disk. The type is
/// `mergerfs`, which runs mergerfs's own mount helper; `fuse.mergerfs` would
/// need a `mount.fuse` helper the system does not have.
pub fn merged_unit(pool: &str, disks: &[String], disk_units: &[String], min_free: u64) -> String {
    let units = disk_units.join(" ");
    format!(
        "# Written by enzimOS Server: the merged view of an adopted array.\n\
         [Unit]\nDescription=Array {pool}\nRequires={units}\nAfter={units}\n\
         [Mount]\nWhat={what}\nWhere={POOL_ROOT}/{pool}\nType=mergerfs\n\
         Options={MERGERFS_OPTIONS},minfreespace={min_free},fsname={pool}\n\
         [Install]\nWantedBy=multi-user.target\n",
        what = disks.join(":"),
    )
}

/// SnapRAID's configuration for one array: the parity file on the parity
/// disk, a content file on every data disk and one on the system disk.
pub fn snapraid_conf(pool: &str, parity_mount: &str, disks: &[ArrayDisk]) -> String {
    let mut out = format!(
        "# Written by enzimOS Server for the adopted array {pool}.\n\
         parity {parity_mount}/snapraid.parity\n\
         content {SNAPRAID_STATE}/snapraid.content\n"
    );
    for disk in disks {
        out.push_str(&format!("content {}/.snapraid.content\n", disk.mount));
    }
    for (n, disk) in disks.iter().enumerate() {
        out.push_str(&format!("data d{} {}\n", n + 1, disk.mount));
    }
    out.push_str("exclude /lost+found/\nexclude *.unrecoverable\nexclude /tmp/\n");
    out
}

fn write_file(path: &str, text: &str) -> Result<(), Refusal> {
    std::fs::write(path, text).map_err(|e| Refusal("command-failed", format!("{path}: {e}")))
}

fn largest(disks: &[ArrayDisk]) -> u64 {
    disks.iter().map(|d| d.size_bytes).max().unwrap_or(0)
}

/// `import-adopt`: `{candidate: "unraid", name, access: [{user, level}]}`.
/// Takes an Unraid array over read-write as a pool; parity stays untouched.
pub struct ImportAdopt {
    pub state: StateFiles,
}

impl Provider for ImportAdopt {
    fn name(&self) -> &'static str {
        "import-adopt"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let name = param_str(params, "name")?;
        if !valid_name(name) {
            return Err(Refusal(
                "request-invalid",
                "pool names are lowercase letters, digits, - and _".into(),
            ));
        }
        let access: Vec<ShareAccess> =
            serde_json::from_value(params["access"].clone()).unwrap_or_default();
        if access.iter().any(|a| !shares::valid_user(&a.user)) {
            return Err(Refusal("request-invalid", "access names accounts".into()));
        }
        if !Path::new("/usr/bin/mergerfs").exists() {
            return Err(Refusal("unavailable", "mergerfs is not installed".into()));
        }
        let durable = self.state.durable();
        if durable.pools.iter().any(|p| p.name == name)
            || Path::new(&format!("{POOL_ROOT}/{name}")).exists()
        {
            return Err(Refusal("name-taken", format!("a pool named {name} exists")));
        }
        let runtime = self.state.runtime();
        if runtime.imports.iter().any(|i| i.id == id) {
            return Err(Refusal(
                "already-imported",
                "release the read-only import first".into(),
            ));
        }
        let inventory = inventory::gather(&durable)?;
        let found = candidates(&inventory, &durable, &runtime, &[]);
        let candidate = found
            .iter()
            .find(|c| c.id == id && c.kind == ImportKind::UnraidArray)
            .ok_or_else(|| Refusal("not-found", format!("no Unraid array named {id}")))?;
        let disks: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.disks.contains(&d.disk.id))
            .map(super::import::import_disk)
            .collect();
        if let Some(d) = disks
            .iter()
            .find(|d| !["xfs", "btrfs"].contains(&d.filesystem.as_str()))
        {
            return Err(Refusal(
                "not-importable",
                format!(
                    "{} has a file system this server can't adopt: {}",
                    d.model, d.filesystem
                ),
            ));
        }
        let parity: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.untouched_disks.contains(&d.disk.id))
            .map(super::import::import_disk)
            .collect();
        let shares: Vec<String> = candidate
            .notes
            .iter()
            .find(|n| n.id == "flash-shares")
            .map(|n| n.value.split(", ").map(str::to_owned).collect())
            .unwrap_or_default();
        Ok(json!({
            "candidate": id,
            "name": name,
            "path": format!("{POOL_ROOT}/{name}"),
            "disks": disks,
            "untouchedDisks": parity,
            "flashShares": shares,
            "access": access,
            "stepIds": ["array-mount", "array-merge", "array-shares", "parity-untouched"],
            "adopts": true,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || adopt(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn adopt(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let name = param_str(plan, "name")?.to_owned();
    if !valid_name(&name) {
        return Err(Refusal("plan-invalid", name));
    }
    let disks: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let parity: Vec<ImportDisk> =
        serde_json::from_value(plan["untouchedDisks"].clone()).unwrap_or_default();
    let access: Vec<ShareAccess> =
        serde_json::from_value(plan["access"].clone()).unwrap_or_default();
    if disks.is_empty() || access.iter().any(|a| !shares::valid_user(&a.user)) {
        return Err(Refusal("plan-invalid", "disks or access".into()));
    }
    progress("checking-disks");
    let durable = state.durable();
    if durable.pools.iter().any(|p| p.name == name) {
        return Err(Refusal("name-taken", name));
    }
    let inventory = inventory::gather(&durable)?;
    check_import_identities(&disks, &inventory)?;
    check_import_identities(&parity, &inventory)?;
    progress("mounting");
    for module in ["xfs", "btrfs", "fuse"] {
        let _ = try_run("modprobe", &[module]);
    }
    let mut members = Vec::new();
    let mut units = Vec::new();
    for (n, disk) in disks.iter().enumerate() {
        let mount = format!("{ARRAY_ROOT}/{name}/disk{}", n + 1);
        std::fs::create_dir_all(&mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
        let unit = unit_name(&mount)?;
        write_file(
            &format!("{UNITS}/{unit}"),
            &disk_unit(&format!("{}-part1", disk.by_id), &mount, &disk.filesystem),
        )?;
        units.push(unit);
        members.push(ArrayDisk {
            id: disk.id.clone(),
            by_id: disk.by_id.clone(),
            filesystem: disk.filesystem.clone(),
            size_bytes: disk.size_bytes,
            mount,
        });
    }
    let merged = format!("{POOL_ROOT}/{name}");
    std::fs::create_dir_all(&merged).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let merged_unit_name = unit_name(&merged)?;
    let mounts: Vec<String> = members.iter().map(|d| d.mount.clone()).collect();
    write_file(
        &format!("{UNITS}/{merged_unit_name}"),
        &merged_unit(&name, &mounts, &units, min_free(&members)),
    )?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    let mut all = units.clone();
    all.push(merged_unit_name.clone());
    let started = run(
        "mount-failed",
        "systemctl",
        &[
            &["enable", "--now"][..],
            &all.iter().map(String::as_str).collect::<Vec<_>>()[..],
        ]
        .concat(),
    );
    if let Err(e) = started {
        // Undo: nothing stays mounted or enabled.
        let _ = try_run(
            "systemctl",
            &[
                &["disable", "--now"][..],
                &all.iter().rev().map(String::as_str).collect::<Vec<_>>()[..],
            ]
            .concat(),
        );
        for unit in &all {
            let _ = std::fs::remove_file(format!("{UNITS}/{unit}"));
        }
        let _ = try_run("systemctl", &["daemon-reload"]);
        return Err(e);
    }
    progress("sharing");
    let mut taken: Vec<String> = durable.shares.iter().map(|s| s.name.clone()).collect();
    let mut new_shares = Vec::new();
    for dataset in folders(&name) {
        let folder = dataset.split_once('/').map_or(dataset.as_str(), |(_, f)| f);
        let Some(share) = super::import::share_name(folder, &taken) else {
            continue;
        };
        taken.push(share.clone());
        let path = format!("{POOL_ROOT}/{dataset}");
        run("command-failed", "chgrp", &[shares::GROUP, &path])?;
        run("command-failed", "chmod", &["2770", &path])?;
        new_shares.push(ShareConfig {
            name: share,
            path,
            source: dataset.clone(),
            read_only: false,
            access: access.clone(),
        });
    }
    let names: Vec<String> = new_shares.iter().map(|s| s.name.clone()).collect();
    let parity_disk = parity.first().map(|d| ArrayDisk {
        id: d.id.clone(),
        by_id: d.by_id.clone(),
        filesystem: String::new(),
        size_bytes: d.size_bytes,
        mount: String::new(),
    });
    state.update_durable(|s| {
        s.pools.push(ManagedPool {
            name: name.clone(),
            kind: PoolKind::Array,
            layout: PoolLayout::Independent,
            disks: members.iter().map(|d| d.id.clone()).collect(),
            uuid: String::new(),
            datasets: Vec::new(),
            array: Some(ArrayConfig {
                source: "unraid".into(),
                disks: members.clone(),
                parity_mode: "none".into(),
                parity_disk: parity_disk.clone(),
            }),
        });
        s.shares.extend(new_shares.clone());
        s.shares.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    })?;
    shares::apply(state)?;
    Ok(json!({ "pool": name, "shares": names, "parity": "none" }))
}

/// `array-parity`: `{pool, mode: "snapraid"}`. Erases the array's old parity
/// disk and keeps SnapRAID parity on it.
pub struct ArrayParitySet {
    pub state: StateFiles,
}

impl Provider for ArrayParitySet {
    fn name(&self) -> &'static str {
        "array-parity"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = param_str(params, "pool")?;
        let mode = param_str(params, "mode")?;
        if mode != "snapraid" {
            return Err(Refusal("request-invalid", "mode is snapraid".into()));
        }
        if !Path::new("/usr/bin/snapraid").exists() {
            return Err(Refusal("unavailable", "SnapRAID is not installed".into()));
        }
        let durable = self.state.durable();
        let managed = durable
            .pools
            .iter()
            .find(|p| p.name == pool)
            .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
        let array = managed
            .array
            .as_ref()
            .ok_or_else(|| Refusal("request-invalid", format!("{pool} is not an array")))?;
        if array.parity_mode != "none" {
            return Err(Refusal(
                "already-set-up",
                format!("{pool} already has parity"),
            ));
        }
        if durable.pools.iter().any(|p| {
            p.array
                .as_ref()
                .is_some_and(|a| a.parity_mode == "snapraid")
        }) {
            return Err(Refusal(
                "request-invalid",
                "another array already has SnapRAID parity".into(),
            ));
        }
        let disk = array.parity_disk.clone().ok_or_else(|| {
            Refusal(
                "request-invalid",
                "this array has no parity disk to use".into(),
            )
        })?;
        if disk.size_bytes < largest(&array.disks) {
            return Err(Refusal(
                "request-invalid",
                "the parity disk is smaller than the largest data disk".into(),
            ));
        }
        let inventory = inventory::gather(&durable)?;
        let present = inventory
            .iter()
            .find(|d| d.disk.id == disk.id && d.by_id == disk.by_id)
            .ok_or_else(|| Refusal("disk-not-found", "the parity disk is not connected".into()))?;
        Ok(json!({
            "pool": pool,
            "mode": mode,
            "disks": [super::import::import_disk(present)],
            "stepIds": ["parity-erase", "parity-format", "parity-config", "parity-sync"],
            "erases": "parity",
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || set_parity(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn set_parity(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let pool = param_str(plan, "pool")?.to_owned();
    let durable = state.durable();
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.clone()))?;
    let array = managed
        .array
        .clone()
        .ok_or_else(|| Refusal("plan-invalid", pool.clone()))?;
    if array.parity_mode != "none" {
        return Err(Refusal("plan-stale", "parity is already set up".into()));
    }
    let mut disk = array
        .parity_disk
        .clone()
        .ok_or_else(|| Refusal("plan-invalid", "no parity disk".into()))?;
    if plan["disks"][0]["id"] != disk.id.as_str() || plan["disks"][0]["byId"] != disk.by_id.as_str()
    {
        return Err(Refusal("plan-stale", "the parity disk changed".into()));
    }
    let inventory = inventory::gather(&durable)?;
    if !inventory
        .iter()
        .any(|d| d.disk.id == disk.id && d.by_id == disk.by_id)
    {
        return Err(Refusal("disk-not-found", disk.id.clone()));
    }
    progress("erasing");
    run("command-failed", "wipefs", &["--all", &disk.by_id])?;
    run(
        "command-failed",
        "sh",
        &[
            "-c",
            "printf 'label: gpt\\ntype=linux, name=\"snapraid-parity\"\\n' | sfdisk --quiet \"$1\"",
            "sfdisk",
            &disk.by_id,
        ],
    )?;
    run("command-failed", "udevadm", &["settle"])?;
    progress("formatting");
    let partition = format!("{}-part1", disk.by_id);
    run(
        "command-failed",
        "mkfs.xfs",
        &["-f", "-q", "-L", "snapraid", &partition],
    )?;
    let mount = format!("{ARRAY_ROOT}/{pool}/parity");
    std::fs::create_dir_all(&mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let unit = unit_name(&mount)?;
    write_file(
        &format!("{UNITS}/{unit}"),
        &disk_unit(&partition, &mount, "xfs"),
    )?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    run("mount-failed", "systemctl", &["enable", "--now", &unit])?;
    disk.filesystem = "xfs".into();
    disk.mount = mount.clone();
    progress("configuring");
    std::fs::create_dir_all(SNAPRAID_STATE)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    write_file(SNAPRAID_CONF, &snapraid_conf(&pool, &mount, &array.disks))?;
    state.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool)
            && let Some(a) = p.array.as_mut()
        {
            a.parity_mode = "snapraid".into();
            a.parity_disk = Some(disk.clone());
            p.layout = PoolLayout::Snapraid;
            if !p.disks.contains(&disk.id) {
                p.disks.push(disk.id.clone());
            }
        }
        Ok(())
    })?;
    progress("syncing");
    run(
        "parity-sync-failed",
        "snapraid",
        &["--conf", SNAPRAID_CONF, "sync"],
    )?;
    run(
        "command-failed",
        "systemctl",
        &["enable", "--now", SYNC_TIMER],
    )?;
    Ok(json!({ "pool": pool, "parity": "snapraid" }))
}

/// Disk ids of the arrays this server manages, data and parity, for the
/// disk inventory.
pub fn member_disks(pools: &[ManagedPool]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pool in pools {
        if let Some(array) = &pool.array {
            for disk in array.disks.iter().chain(array.parity_disk.iter()) {
                out.insert(disk.id.clone(), pool.name.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(n: usize, size: u64) -> ArrayDisk {
        ArrayDisk {
            id: format!("serial-D{n}"),
            by_id: format!("/dev/disk/by-id/ata-D{n}"),
            filesystem: "xfs".into(),
            size_bytes: size,
            mount: format!("{ARRAY_ROOT}/tower/disk{n}"),
        }
    }

    #[test]
    fn units_mount_each_disk_and_merge_them_after_all_of_them() {
        let unit = disk_unit(
            "/dev/disk/by-id/ata-D1-part1",
            "/srv/arrays/tower/disk1",
            "xfs",
        );
        assert!(unit.contains("What=/dev/disk/by-id/ata-D1-part1\n"));
        assert!(unit.contains("Type=xfs\nOptions=nouuid,nodev,nosuid\n"));
        let btrfs = disk_unit("/dev/x", "/srv/arrays/tower/disk2", "btrfs");
        assert!(btrfs.contains("Options=nodev,nosuid\n"));
        let merged = merged_unit(
            "tower",
            &[
                "/srv/arrays/tower/disk1".into(),
                "/srv/arrays/tower/disk2".into(),
            ],
            &["a.mount".into(), "b.mount".into()],
            1 << 30,
        );
        assert!(merged.contains("Requires=a.mount b.mount\nAfter=a.mount b.mount\n"));
        assert!(merged.contains("What=/srv/arrays/tower/disk1:/srv/arrays/tower/disk2\n"));
        assert!(merged.contains("Where=/srv/pools/tower\nType=mergerfs\n"));
        assert!(merged.contains("category.create=mfs"));
        assert!(merged.contains("minfreespace=1073741824,fsname=tower\n"));
        assert_eq!(min_free(&[disk(1, 8 << 40), disk(2, 4 << 40)]), 4 << 30);
        assert_eq!(min_free(&[disk(1, 2 << 30)]), (2 << 30) / 20);
    }

    #[test]
    fn snapraid_keeps_a_content_file_on_every_data_disk() {
        let conf = snapraid_conf(
            "tower",
            "/srv/arrays/tower/parity",
            &[disk(1, 1), disk(2, 1)],
        );
        assert!(conf.contains("parity /srv/arrays/tower/parity/snapraid.parity\n"));
        assert!(
            conf.contains("content /var/lib/enzimos-server-system/snapraid/snapraid.content\n")
        );
        assert!(conf.contains("content /srv/arrays/tower/disk1/.snapraid.content\n"));
        assert!(conf.contains("content /srv/arrays/tower/disk2/.snapraid.content\n"));
        assert!(
            conf.contains("data d1 /srv/arrays/tower/disk1\ndata d2 /srv/arrays/tower/disk2\n")
        );
    }

    #[test]
    fn shares_come_from_plain_top_level_folders() {
        assert!(folder_name("Media"));
        assert!(folder_name("appdata"));
        assert!(!folder_name(".snapraid.content"));
        assert!(!folder_name("lost+found"));
        assert!(!folder_name(""));
    }

    #[test]
    fn the_parity_disk_counts_as_a_member_before_it_is_used() {
        let pools = vec![ManagedPool {
            name: "tower".into(),
            kind: PoolKind::Array,
            layout: PoolLayout::Independent,
            disks: vec!["serial-D1".into()],
            uuid: String::new(),
            datasets: vec![],
            array: Some(ArrayConfig {
                source: "unraid".into(),
                disks: vec![disk(1, 10)],
                parity_mode: "none".into(),
                parity_disk: Some(ArrayDisk {
                    mount: String::new(),
                    filesystem: String::new(),
                    ..disk(9, 20)
                }),
            }),
        }];
        let members = member_disks(&pools);
        assert_eq!(members.get("serial-D1").map(String::as_str), Some("tower"));
        assert_eq!(members.get("serial-D9").map(String::as_str), Some("tower"));
        assert_eq!(largest(&pools[0].array.as_ref().unwrap().disks), 10);
    }
}
