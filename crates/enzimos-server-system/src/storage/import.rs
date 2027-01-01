//! Read-only imports of foreign ZFS pools (`readonly=on`, no cachefile), Btrfs file systems and Unraid arrays (`norecovery`/`rescue=nologreplay`, parity unopened).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use enzimos_server_protocol::{
    AccessLevel, DiskRole, ImportCandidate, ImportKind, ImportNote, ShareAccess, StorageDisk,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::state::{ActiveImport, Durable, Runtime, ShareConfig, StateFiles};
use super::{IMPORT_ROOT, inventory, keyed, param_str, pools, run, shares, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// One pool in `zpool import`'s scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScannedPool {
    pub name: String,
    pub guid: String,
    pub state: String,
    /// The `status:` text, if any.
    pub status: String,
    /// Present leaf devices listed under `config:`.
    pub devices: Vec<String>,
    /// Whether a device is missing or being replaced.
    pub incomplete: bool,
}

fn is_vdev_header(name: &str) -> bool {
    matches!(
        name,
        "logs" | "cache" | "spares" | "special" | "dedup" | "NAME"
    ) || name.starts_with("mirror-")
        || name.starts_with("raidz")
        || name.starts_with("draid")
        || name.starts_with("replacing-")
        || name.starts_with("spare-")
}

/// Parses `zpool import` (the scan that lists importable pools).
pub fn parse_zpool_scan(output: &str) -> Vec<ScannedPool> {
    let mut pools = Vec::new();
    let mut current: Option<ScannedPool> = None;
    let mut in_status = false;
    let mut in_config = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("pool: ") {
            pools.extend(current.take());
            current = Some(ScannedPool {
                name: name.trim().to_owned(),
                ..ScannedPool::default()
            });
            in_status = false;
            in_config = false;
            continue;
        }
        let Some(pool) = current.as_mut() else {
            continue;
        };
        if let Some(id) = trimmed.strip_prefix("id: ") {
            pool.guid = id.trim().to_owned();
            in_status = false;
            in_config = false;
        } else if let Some(state) = trimmed.strip_prefix("state: ") {
            pool.state = state.trim().to_owned();
            in_status = false;
            in_config = false;
        } else if let Some(status) = trimmed.strip_prefix("status: ") {
            pool.status = status.trim().to_owned();
            in_status = true;
            in_config = false;
        } else if trimmed.starts_with("config:") {
            in_status = false;
            in_config = true;
        } else if trimmed.starts_with("action:")
            || trimmed.starts_with("see:")
            || trimmed.starts_with("errors:")
            || trimmed.starts_with("comment:")
        {
            in_status = false;
            in_config = false;
        } else if in_status && !trimmed.is_empty() {
            pool.status.push(' ');
            pool.status.push_str(trimmed);
        } else if in_config && !trimmed.is_empty() {
            if trimmed.contains(':')
                && trimmed
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.ends_with(':'))
            {
                in_config = false;
                continue;
            }
            let mut cols = trimmed.split_whitespace();
            let Some(dev) = cols.next() else {
                continue;
            };
            let state = cols.next().unwrap_or_default();
            pool.incomplete |= dev.starts_with("replacing-")
                || dev.starts_with("spare-")
                || ["DEGRADED", "FAULTED", "OFFLINE", "REMOVED", "UNAVAIL"].contains(&state);
            if dev == pool.name
                || is_vdev_header(dev)
                || dev.chars().all(|c| c.is_ascii_digit())
                || !matches!(state, "ONLINE" | "DEGRADED")
            {
                continue;
            }
            pool.devices.push(dev.to_owned());
        }
    }
    pools.extend(current);
    pools
}

#[derive(Debug, Default)]
pub struct Scan {
    pub pools: Vec<ScannedPool>,
    /// Names a pool can't be imported under.
    pub taken: BTreeSet<String>,
    /// LVM volume groups whose name more than one group has.
    pub shared_groups: BTreeSet<String>,
    pub btrfs: Vec<super::adopt::FoundBtrfs>,
    /// Encrypted disks that a recovery key may open.
    pub encrypted: Vec<String>,
}

/// Reads labels only; it imports nothing.
pub fn scan(durable: &Durable, inventory: &[StorageDisk]) -> Scan {
    // It takes seconds for each pool with a missing disk, also for the
    // server's own.
    let other_pools = inventory
        .iter()
        .any(|d| matches!(d.role, DiskRole::ZfsMember { .. }));
    Scan {
        pools: other_pools
            .then(super::silent::zpool_import_scan)
            .flatten()
            .map(|o| parse_zpool_scan(&o))
            .unwrap_or_default(),
        taken: pools::taken_names(durable),
        shared_groups: super::lvm::shared_names(inventory),
        btrfs: super::adopt::scan_btrfs(durable, inventory),
        encrypted: super::keyed::unknown_disks(inventory),
    }
}

/// `name` when it is free, or the first free one of `name-2`, `name-3`, ….
/// A name the server's rules don't allow is only kept with `keep`.
pub fn free_name(name: &str, keep: bool, taken: &BTreeSet<String>) -> String {
    if (keep || pools::check_name(name).is_ok()) && !taken.contains(name) {
        return name.to_owned();
    }
    let mut base: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c))
        .collect();
    base.truncate(28);
    if pools::check_name(&base).is_err() {
        base = "pool".into();
    }
    std::iter::once(base.clone())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|n| !taken.contains(n))
        .expect("endless names")
}

/// The features of a pool that ZFS doesn't know here, when it can still be read.
pub fn unknown_features(pool: &ScannedPool) -> Option<&str> {
    let (_, features) = pool.status.split_once("read-only mode")?;
    Some(features.split_once("this system:")?.1.trim())
}

/// Why a scanned pool cannot be imported read-only here, if it cannot.
fn zfs_blockers(scan: Option<&ScannedPool>) -> Vec<ImportNote> {
    let mut notes = Vec::new();
    match scan {
        None => notes.push(ImportNote::new("incomplete", "")),
        Some(pool) if unknown_features(pool).is_some() => {}
        Some(pool) => {
            if pool.status.contains("currently imported by another system") {
                notes.push(ImportNote::new("in-use-elsewhere", ""));
            }
            if !["ONLINE", "DEGRADED"].contains(&pool.state.as_str()) {
                notes.push(ImportNote::new("pool-state", pool.state.to_lowercase()));
            }
            if pool.status.contains("not supported") || pool.status.contains("unsupported") {
                notes.push(ImportNote::new("unsupported-features", ""));
            }
        }
    }
    notes
}

/// Everything that could be imported, and what is imported now.
pub fn candidates(
    inventory: &[StorageDisk],
    runtime: &Runtime,
    scan: &Scan,
) -> Vec<ImportCandidate> {
    let mut out = Vec::new();
    let mut zfs: BTreeMap<String, (String, String, Vec<String>)> = BTreeMap::new();
    for disk in inventory {
        if let DiskRole::ZfsMember {
            pool,
            guid,
            last_host,
        } = &disk.role
        {
            let entry = zfs
                .entry(guid.clone())
                .or_insert_with(|| (pool.clone(), last_host.clone(), Vec::new()));
            entry.2.push(disk.disk.id.clone());
        }
    }
    for (guid, (name, host, disks)) in zfs {
        let id = format!("zfs-{guid}");
        let active = runtime.imports.iter().find(|i| i.id == id);
        let scanned = scan.pools.iter().find(|p| p.guid == guid);
        let blockers = if active.is_some() {
            Vec::new()
        } else {
            zfs_blockers(scanned)
        };
        let mut notes = blockers.clone();
        let import_name = match active {
            Some(a) => a.zfs_pool.clone(),
            None => free_name(&name, true, &scan.taken),
        };
        if import_name != name {
            notes.push(match active {
                Some(_) => ImportNote::new("imported-as", import_name.clone()),
                None => ImportNote::new("name-taken", name.clone()),
            });
        }
        let (refused, elsewhere) = match active {
            Some(a) => (a.adopt_refused.clone(), a.other_system),
            None => scanned
                .map(super::adopt::zfs_verdict)
                .map_or_else(Default::default, |(refused, elsewhere)| {
                    (refused.to_owned(), elsewhere)
                }),
        };
        let other_system = elsewhere.then(|| host.clone());
        if !host.is_empty() {
            notes.insert(0, ImportNote::new("last-used-by", host));
        }
        // TrueNAS keeps its own system in this pool; it holds no files of
        // the user's.
        if name == "boot-pool" {
            notes.push(ImportNote::new("system-pool", ""));
        }
        if let Some(pool) = scanned
            && !pool.status.is_empty()
            && blockers.is_empty()
        {
            notes.push(ImportNote::new("zfs-status", pool.status.clone()));
        }
        if blockers.is_empty() && scanned.is_some_and(|p| p.state == "DEGRADED") {
            notes.push(ImportNote::new("degraded", ""));
        }
        out.push(ImportCandidate {
            id,
            kind: ImportKind::ZfsPool,
            name,
            import_name,
            disks,
            untouched_disks: Vec::new(),
            importable: active.is_none() && blockers.is_empty(),
            notes,
            imported: active.is_some(),
            shares: active
                .map(|a| a.shares.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_default(),
            missing: Vec::new(),
            encrypted: false,
            unlocked: String::new(),
            locked_datasets: active.map(|a| a.locked.clone()).unwrap_or_default(),
            adoptable: blockers.is_empty() && refused.is_empty(),
            adopt_refused: refused,
            other_system,
            recovery_key: active.is_some_and(|a| a.recovery_key),
        });
    }
    let data: Vec<String> = inventory
        .iter()
        .filter(|d| matches!(d.role, DiskRole::UnraidData { .. }))
        .map(|d| d.disk.id.clone())
        .collect();
    if !data.is_empty() {
        let parity = inventory
            .iter()
            .filter(|d| d.role == DiskRole::UnraidParity)
            .map(|d| d.disk.id.clone())
            .collect();
        let flash = inventory.iter().find_map(|d| match &d.role {
            DiskRole::UnraidFlash {
                server_name,
                shares,
                array_disks,
                parity_disks,
                ..
            } => Some((
                server_name.clone(),
                shares.clone(),
                array_disks.clone(),
                parity_disks.clone(),
            )),
            _ => None,
        });
        let missing = flash
            .as_ref()
            .map(|f| super::unraid::missing(&f.2, &f.3, inventory))
            .unwrap_or_default();
        // Encrypted data disks, and how they are unlocked: a mode only when
        // every one of them is unlocked the same way.
        let modes: Vec<&str> = inventory
            .iter()
            .filter_map(|d| match &d.role {
                DiskRole::UnraidData {
                    encrypted: true,
                    unlocked,
                    ..
                } => Some(unlocked.as_str()),
                _ => None,
            })
            .collect();
        let unlocked = match modes.first() {
            Some(first) if modes.iter().all(|m| m == first) => first.to_string(),
            _ => String::new(),
        };
        let active = runtime.imports.iter().find(|i| i.id == "unraid");
        let mut notes = vec![ImportNote::new("parity-untouched", "")];
        if !missing.is_empty() {
            let names: Vec<&str> = missing.iter().map(|m| m.name.as_str()).collect();
            notes.insert(0, ImportNote::new("missing-disks", names.join(", ")));
        }
        let cached = inventory.iter().find_map(|d| match &d.role {
            DiskRole::UnraidFlash { cached_shares, .. } if !cached_shares.is_empty() => {
                Some(cached_shares.join(", "))
            }
            _ => None,
        });
        if let Some(shares) = cached {
            notes.push(ImportNote::new("cached-shares", shares));
        }
        if let Some((_, shares, _, _)) = &flash
            && !shares.is_empty()
        {
            notes.push(ImportNote::new("flash-shares", shares.join(", ")));
        }
        let server = flash.map(|f| f.0).filter(|n| !n.is_empty());
        out.push(ImportCandidate {
            id: "unraid".into(),
            kind: ImportKind::UnraidArray,
            import_name: free_name(server.as_deref().unwrap_or("array"), false, &scan.taken),
            name: server.unwrap_or_else(|| "Unraid array".into()),
            disks: data,
            untouched_disks: parity,
            importable: active.is_none(),
            notes,
            imported: active.is_some(),
            shares: active
                .map(|a| a.shares.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_default(),
            missing,
            encrypted: !modes.is_empty(),
            unlocked,
            locked_datasets: Vec::new(),
            adoptable: false,
            adopt_refused: String::new(),
            other_system: None,
            recovery_key: false,
        });
    }
    out.extend(super::keyed::candidate(&scan.encrypted, runtime));
    out.extend(super::adopt::btrfs_candidates(
        &scan.btrfs,
        runtime,
        &scan.taken,
    ));
    out.extend(super::cache::candidates(inventory));
    out.extend(super::lvm::candidates(
        inventory,
        runtime,
        &scan.shared_groups,
    ));
    out
}

/// A disk as an import plan names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportDisk {
    pub id: String,
    pub by_id: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    pub filesystem: String,
    /// A LUKS-encrypted Unraid disk, used through its mapping.
    #[serde(default)]
    pub encrypted: bool,
}

pub fn import_disk(disk: &StorageDisk) -> ImportDisk {
    ImportDisk {
        id: disk.disk.id.clone(),
        by_id: disk.by_id.clone(),
        model: disk.disk.model.clone(),
        serial: disk.disk.serial.clone(),
        size_bytes: disk.disk.size_bytes,
        encrypted: matches!(
            disk.role,
            DiskRole::UnraidData {
                encrypted: true,
                ..
            } | DiskRole::UnraidCache { .. }
        ),
        filesystem: match &disk.role {
            DiskRole::UnraidData { filesystem, .. } => filesystem.clone(),
            DiskRole::ZfsMember { .. } => "zfs".into(),
            DiskRole::UnraidCache { .. } => "btrfs".into(),
            DiskRole::PlainData { filesystem, .. } => filesystem.clone(),
            _ => String::new(),
        },
    }
}

/// Checks the disks are the same disks, with the same contents, as planned.
pub fn check_import_identities(
    planned: &[ImportDisk],
    inventory: &[StorageDisk],
) -> Result<(), Refusal> {
    for disk in planned {
        let current = inventory
            .iter()
            .find(|d| d.disk.id == disk.id)
            .ok_or_else(|| {
                Refusal(
                    "plan-stale",
                    format!("{} {} is gone", disk.model, disk.serial),
                )
            })?;
        if import_disk(current) != *disk {
            return Err(Refusal(
                "plan-stale",
                format!("{} {} changed since the plan", disk.model, disk.serial),
            ));
        }
    }
    Ok(())
}

/// The share name for an imported folder: sanitised, and distinct from the
/// shares that exist.
pub fn share_name(folder: &str, taken: &[String]) -> Option<String> {
    if shares::reserved_section(folder) {
        return None;
    }
    let mut name: String = folder
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    name = name.trim_matches('-').to_owned();
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) {
        name = format!("s-{name}");
    }
    name.truncate(28);
    if !super::shares::valid_share_name(&name) {
        return None;
    }
    let mut candidate = name.clone();
    let mut n = 2;
    while taken.contains(&candidate) {
        candidate = format!("{name}-{n}");
        n += 1;
    }
    Some(candidate)
}

/// `import-readonly`: `{candidate, readers: [user], name?}`. `name` is a ZFS
/// pool's name on this server while it is imported.
pub struct ImportReadOnly {
    pub state: StateFiles,
}

impl Provider for ImportReadOnly {
    fn name(&self) -> &'static str {
        "import-readonly"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let readers: Vec<String> =
            serde_json::from_value(params["readers"].clone()).unwrap_or_default();
        if readers.iter().any(|r| !shares::valid_user(r)) {
            return Err(Refusal(
                "request-invalid",
                "readers are account names".into(),
            ));
        }
        let durable = self.state.durable();
        let runtime = self.state.runtime();
        let inventory = inventory::gather(&durable)?;
        let mut scan = scan(&durable, &inventory);
        let unlocked = match keyed::peek(params)?.filter(|_| id.starts_with("btrfs-")) {
            Some(key) => Some(keyed::look(&runtime, &inventory, id, &key)?),
            None => None,
        };
        scan.btrfs.extend(unlocked.iter().map(|u| u.found.clone()));
        let found = candidates(&inventory, &runtime, &scan);
        let candidate = found
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Refusal("not-found", format!("nothing to import named {id}")))?;
        if candidate.encrypted && candidate.unlocked.is_empty() {
            return Err(Refusal(
                "locked",
                "unlock the encrypted disks with the Unraid passphrase first".into(),
            ));
        }
        if !candidate.importable {
            let why: Vec<String> = candidate
                .notes
                .iter()
                .map(|n| format!("{} {}", n.id, n.value))
                .collect();
            return Err(Refusal("not-importable", why.join("; ")));
        }
        let mut import_name = String::new();
        if candidate.kind == ImportKind::BtrfsPool {
            import_name = candidate.name.clone();
            for disk in &inventory {
                if candidate.disks.contains(&disk.disk.id) {
                    durable.refuse_vm_disk(disk)?;
                }
            }
        }
        if candidate.kind == ImportKind::ZfsPool {
            import_name = match params["name"].as_str() {
                Some(name) => name.to_owned(),
                None => candidate.import_name.clone(),
            };
            if import_name != candidate.name {
                pools::check_name(&import_name)?;
            }
            pools::check_name_free(&durable, &import_name)?;
        }
        let disks: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.disks.contains(&d.disk.id))
            .map(import_disk)
            .collect();
        let untouched: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.untouched_disks.contains(&d.disk.id))
            .map(import_disk)
            .collect();
        let mut import = vec![
            "zpool",
            "import",
            "-f",
            "-o",
            "readonly=on",
            "-o",
            "cachefile=none",
            "-N",
        ];
        if import_name != candidate.name {
            import.push("-t");
        }
        // Step ids the UI words; the mount options are in `commands`.
        let (steps, commands): (Vec<&str>, Vec<Vec<&str>>) = match candidate.kind {
            ImportKind::ZfsPool => (
                vec!["zfs-import", "zfs-mount", "share-folders"],
                vec![import, vec!["zfs", "mount"]],
            ),
            ImportKind::BtrfsPool => (
                vec!["btrfs-mount", "share-folders"],
                vec![vec!["mount", "-t", "btrfs", "-o", "ro,rescue=nologreplay"]],
            ),
            ImportKind::LvmVolumeGroup => (
                vec!["lvm-activate", "lvm-mount", "share-folders"],
                vec![
                    vec![
                        "vgchange",
                        "--config",
                        "activation/read_only_volume_list",
                        "-ay",
                    ],
                    vec!["mount", "-o", "ro,noload"],
                    vec!["losetup", "--read-only", "--partscan"],
                ],
            ),
            ImportKind::EncryptedDisks => return Err(keyed::needs_key()),
            ImportKind::UnraidCache => {
                return Err(Refusal(
                    "request-invalid",
                    "a cache disk can only be adopted".into(),
                ));
            }
            ImportKind::UnraidArray => (
                vec![
                    "unraid-mount",
                    "unraid-merge",
                    "share-folders",
                    "parity-untouched",
                ],
                vec![
                    vec!["mount", "-t", "xfs", "-o", "ro,norecovery,nouuid"],
                    vec!["mount", "-t", "btrfs", "-o", "ro,rescue=nologreplay"],
                    vec!["mount", "-t", "overlay", "-o", "ro,lowerdir=…"],
                ],
            ),
        };
        let mut plan = json!({
            "candidate": candidate.id,
            "kind": candidate.kind,
            "name": candidate.name,
            "importName": import_name,
            "disks": disks,
            "untouchedDisks": untouched,
            "missing": candidate.missing,
            "readers": readers,
            "adoptRefused": candidate.adopt_refused,
            "otherSystem": candidate.other_system.is_some(),
            "stepIds": steps,
            "commands": commands,
            "writes": "Nothing is written to these disks.",
        });
        keyed::note(params, &mut plan);
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || import(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn import(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "candidate")?.to_owned();
    let disks: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let readers: Vec<String> = serde_json::from_value(plan["readers"].clone()).unwrap_or_default();
    if readers.iter().any(|r| !shares::valid_user(r)) {
        return Err(Refusal("plan-invalid", "readers".into()));
    }
    progress("checking-disks");
    let durable = state.durable();
    if state.runtime().imports.iter().any(|i| i.id == id) {
        return Err(Refusal("already-imported", id));
    }
    let inventory = inventory::gather(&durable)?;
    check_import_identities(&disks, &inventory)?;
    let root = format!("{IMPORT_ROOT}/{id}");
    std::fs::create_dir_all(&root).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let mut active = ActiveImport {
        id: id.clone(),
        zfs_pool: String::new(),
        zfs_original: String::new(),
        mounts: Vec::new(),
        loops: Vec::new(),
        volume_group: String::new(),
        readers: readers.clone(),
        locked: Vec::new(),
        adopt_refused: String::new(),
        other_system: false,
        recovery_key: false,
        unlocked: None,
        shares: Vec::new(),
    };
    let access: Vec<ShareAccess> = readers
        .iter()
        .map(|user| ShareAccess {
            user: user.clone(),
            level: AccessLevel::Read,
        })
        .collect();
    let mut folders: Vec<(String, String)> = Vec::new();
    let outcome = (|| {
        if let Some(guid) = id.strip_prefix("zfs-") {
            if !guid.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Refusal("plan-invalid", id.clone()));
            }
            let original = param_str(plan, "name")?;
            let name = param_str(plan, "importName")?;
            let renamed = name != original;
            if renamed {
                pools::check_name(name).map_err(|e| Refusal("plan-invalid", e.1))?;
            }
            pools::check_name_free(&durable, name)?;
            progress("importing");
            let mut args = vec![
                "import",
                // Pools come from another host that never exported them;
                // read-only, forcing writes nothing.
                "-f",
                "-o",
                "readonly=on",
                "-o",
                "cachefile=none",
                "-N",
                "-R",
                &root,
                "-d",
                "/dev/disk/by-id",
            ];
            // The disks keep their own name: this one is temporary and lasts
            // until the pool is exported.
            if renamed {
                args.push("-t");
            }
            args.push(guid);
            if renamed {
                args.push(name);
            }
            run("import-failed", "zpool", &args)?;
            let pool = run("import-failed", "zpool", &["list", "-H", "-o", "name,guid"])?
                .lines()
                .find_map(|l| {
                    l.split_once('\t')
                        .filter(|(_, g)| *g == guid)
                        .map(|(n, _)| n.to_owned())
                })
                .ok_or_else(|| Refusal("import-failed", "the pool did not appear".into()))?;
            active.zfs_pool = pool.clone();
            active.zfs_original = original.to_owned();
            active.locked = super::zfs_keys::locked(&pool)?;
            active.adopt_refused = plan["adoptRefused"].as_str().unwrap_or_default().to_owned();
            active.recovery_key = active.locked.iter().any(|l| l.name == pool)
                && super::pool_crypto::has_recovery_key(&pool)?;
            if active.recovery_key && active.adopt_refused == super::adopt::INCOMPLETE {
                active.adopt_refused.clear();
            } else if active.adopt_refused.is_empty()
                && !active.locked.is_empty()
                && !active.recovery_key
            {
                active.adopt_refused = "encrypted".into();
            }
            active.other_system = plan["otherSystem"] == true;
            progress("mounting");
            let listing = run(
                "import-failed",
                "zfs",
                &[
                    "list",
                    "-H",
                    "-r",
                    "-t",
                    "filesystem",
                    "-o",
                    "name,mountpoint,canmount,keystatus",
                    &pool,
                ],
            )?;
            for line in listing.lines() {
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() != 4
                    || f[2] == "off"
                    || f[2] == "noauto" && f[0] != pool
                    || f[1] == "none"
                    || f[1] == "legacy"
                    || f[3] == "unavailable"
                {
                    continue;
                }
                if run("import-failed", "zfs", &["mount", f[0]]).is_ok() {
                    let depth = f[0].matches('/').count();
                    if depth == 1
                        || (depth == 0
                            && !listing.lines().any(|l| l.starts_with(&format!("{pool}/"))))
                    {
                        folders.push((
                            f[0].rsplit('/').next().unwrap_or(f[0]).to_owned(),
                            f[1].to_owned(),
                        ));
                    }
                }
            }
        } else if id == "unraid" {
            progress("mounting");
            // Pre-load filesystem modules; mount can fail with "wrong fs type" if on-demand load is skipped.
            for module in ["xfs", "btrfs", "overlay"] {
                let _ = try_run("modprobe", &[module]);
            }
            let mut disk_roots = Vec::new();
            for (n, disk) in disks.iter().enumerate() {
                let target = format!("{root}/disks/{}", n + 1);
                std::fs::create_dir_all(&target)
                    .map_err(|e| Refusal("command-failed", e.to_string()))?;
                let partition =
                    super::unraid::data_device(&disk.by_id, &disk.serial, disk.encrypted);
                let (fs, options) = match disk.filesystem.as_str() {
                    "xfs" => ("xfs", "ro,norecovery,nouuid,nodev,nosuid,noexec"),
                    "btrfs" => ("btrfs", "ro,rescue=nologreplay,nodev,nosuid,noexec"),
                    other => {
                        return Err(Refusal(
                            "import-failed",
                            format!("unsupported file system {other}"),
                        ));
                    }
                };
                run(
                    "import-failed",
                    "mount",
                    &["-t", fs, "-o", options, &partition, &target],
                )?;
                active.mounts.push(target.clone());
                disk_roots.push(target);
            }
            let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for disk_root in &disk_roots {
                for entry in std::fs::read_dir(disk_root).into_iter().flatten().flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || name == "lost+found" || !entry.path().is_dir() {
                        continue;
                    }
                    names
                        .entry(name)
                        .or_default()
                        .push(entry.path().to_string_lossy().into_owned());
                }
            }
            progress("merging");
            for (name, lowers) in names {
                let target = format!("{root}/shares/{}", name.replace('/', "_"));
                std::fs::create_dir_all(&target)
                    .map_err(|e| Refusal("command-failed", e.to_string()))?;
                if lowers.len() == 1 {
                    run(
                        "import-failed",
                        "mount",
                        &[
                            "--bind",
                            "-o",
                            "ro,nodev,nosuid,noexec",
                            &lowers[0],
                            &target,
                        ],
                    )?;
                } else {
                    // No upper layer: the merged view is read-only by
                    // construction. Earlier disks win on name clashes.
                    let options = format!("ro,nodev,nosuid,noexec,lowerdir={}", lowers.join(":"));
                    run(
                        "import-failed",
                        "mount",
                        &["-t", "overlay", "overlay", "-o", &options, &target],
                    )?;
                }
                active.mounts.push(target.clone());
                folders.push((name, target));
            }
        } else if let Some(uuid) = id.strip_prefix("btrfs-") {
            let found = if let Some(key) = keyed::take(plan)? {
                let found = keyed::look(&state.runtime(), &inventory, &id, &key)?.keep_open();
                active.unlocked = Some(found.clone());
                found
            } else {
                super::adopt::scan_btrfs(&durable, &inventory)
                    .into_iter()
                    .find(|f| f.uuid == uuid)
                    .ok_or_else(|| Refusal("plan-stale", id.clone()))?
            };
            progress("mounting");
            let target = format!("{root}/disks/1");
            std::fs::create_dir_all(&target)
                .map_err(|e| Refusal("command-failed", e.to_string()))?;
            super::adopt::mount_to_read(&found, &target)?;
            active.mounts.push(target.clone());
            for entry in std::fs::read_dir(&target).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if super::array::folder_name(&name) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                    folders.push((name, entry.path().to_string_lossy().into_owned()));
                }
            }
            folders.sort();
            if folders.is_empty() {
                folders.push((param_str(plan, "importName")?.to_owned(), target));
            }
        } else if let Some(vg) = id.strip_prefix("lvm-") {
            if !super::lvm::valid_vg(vg) {
                return Err(Refusal("plan-invalid", id.clone()));
            }
            progress("importing");
            active.volume_group = vg.to_owned();
            super::lvm::activate_read_only(vg)?;
            progress("mounting");
            folders.extend(super::lvm::mount_volumes(vg, &root, &mut active)?);
        } else {
            return Err(Refusal("plan-invalid", id.clone()));
        }
        Ok(())
    })();
    if let Err(e) = outcome {
        release_mounts(&active);
        return Err(e);
    }
    let names = super::smart_pools::names::hold()
        .and_then(|held| Ok((held, super::smart_pools::names::taken(state)?)));
    let (held, mut taken) = match names {
        Ok(names) => names,
        Err(e) => {
            release_mounts(&active);
            return Err(e);
        }
    };
    taken.extend(state.durable().shares.into_iter().map(|s| s.name));
    taken.extend(
        state
            .runtime()
            .imports
            .iter()
            .flat_map(|i| i.shares.iter().map(|s| s.name.clone())),
    );
    for (folder, path) in folders {
        if let Some(name) = share_name(&folder, &taken) {
            taken.push(name.clone());
            active.shares.push(ShareConfig {
                name,
                path,
                source: id.clone(),
                read_only: true,
                access: access.clone(),
                groups: vec![],
                nfs: None,
                time_machine: None,
                previous_versions: None,
                recycle_days: 0,
                guest: None,
                folder: false,
            });
        }
    }
    let names: Vec<String> = active.shares.iter().map(|s| s.name.clone()).collect();
    state.update_runtime(|r| {
        r.imports.push(active.clone());
        Ok(())
    })?;
    drop(held);
    progress("sharing");
    shares::apply(state)?;
    Ok(json!({ "imported": id, "shares": names }))
}

pub fn release_mounts(active: &ActiveImport) -> Vec<String> {
    let mut problems = Vec::new();
    for mount in active.mounts.iter().rev() {
        if let Err(e) = run("release-failed", "umount", &[mount]) {
            problems.push(e.1);
        }
    }
    for member in active.unlocked.iter().flat_map(|u| &u.luks) {
        super::mirror::close_mapper(&member.mapper);
    }
    for device in active.loops.iter().rev() {
        if let Err(e) = run("release-failed", "losetup", &["-d", device]) {
            problems.push(e.1);
        }
    }
    if !active.volume_group.is_empty()
        && let Err(e) = run("release-failed", "vgchange", &["-an", &active.volume_group])
    {
        problems.push(e.1);
    }
    if !active.zfs_pool.is_empty()
        && let Err(e) = super::export_pool("release-failed", &active.zfs_pool)
    {
        problems.push(e.1);
    }
    let root = Path::new(IMPORT_ROOT).join(&active.id);
    for dir in ["shares", "disks", "volumes"] {
        if let Ok(entries) = std::fs::read_dir(root.join(dir)) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
        let _ = std::fs::remove_dir(root.join(dir));
    }
    let _ = std::fs::remove_dir(&root);
    problems
}

/// `import-release`: `{candidate}`. Stops sharing and unmounts.
pub struct ImportRelease {
    pub state: StateFiles,
}

impl Provider for ImportRelease {
    fn name(&self) -> &'static str {
        "import-release"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let runtime = self.state.runtime();
        let active = runtime
            .imports
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not imported")))?;
        Ok(json!({
            "candidate": id,
            "shares": active.shares.iter().map(|s| &s.name).collect::<Vec<_>>(),
            "stepIds": ["unshare", "unmount"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "candidate")?.to_owned();
                let active = state
                    .runtime()
                    .imports
                    .into_iter()
                    .find(|i| i.id == id)
                    .ok_or_else(|| Refusal("not-found", id.clone()))?;
                progress("unsharing");
                state.update_runtime(|r| {
                    r.imports.retain(|i| i.id != id);
                    Ok(())
                })?;
                shares::apply(&state)?;
                progress("unmounting");
                let problems = release_mounts(&active);
                // Encrypted disks unlocked for the import are locked again.
                if id == "unraid" && problems.is_empty() {
                    let _ = super::unraid::lock_candidate(&state);
                }
                if problems.is_empty() {
                    Ok(json!({ "released": id }))
                } else {
                    Err(Refusal("release-failed", problems.join("; ")))
                }
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth};

    const SCAN: &str = "   pool: tank
     id: 1234567
  state: ONLINE
 status: The pool was last accessed by another system.
 action: The pool can be imported using its name or numeric identifier and
\tthe '-f' flag.
   see: https://openzfs.github.io/openzfs-docs/msg/ZFS-8000-EY
 config:

\ttank        ONLINE
\t  mirror-0  ONLINE
\t    vdb1    ONLINE

   pool: ahead
     id: 98
  state: UNAVAIL
 status: The pool can only be accessed in read-only mode on this system. It
\tcannot be accessed in read-write mode because it uses the following
\tfeature(s) not supported on this system:
\tcom.example:counted
 action: The pool cannot be imported in read-write mode.
 config:

   pool: newer
     id: 99
  state: UNAVAIL
 status: The pool uses the following feature(s) not supported on this system:
\tcom.example:shiny
 action: The pool cannot be imported.
 config:
";

    fn disk(id: &str, role: DiskRole) -> StorageDisk {
        StorageDisk {
            disk: Disk {
                name: id.into(),
                id: id.into(),
                model: "M".into(),
                serial: id.to_uppercase(),
                size_bytes: 8,
                rotational: true,
                transport: "sata".into(),
                health: DiskHealth::Good,
                health_notes: vec![],
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role,
            by_id: format!("/dev/disk/by-id/ata-M_{}", id.to_uppercase()),
            identity_shared: false,
            silent: false,
        }
    }

    #[test]
    fn candidates_from_the_inventory() {
        let zfs = |pool: &str, guid: &str| DiskRole::ZfsMember {
            pool: pool.into(),
            guid: guid.into(),
            last_host: "truenas".into(),
        };
        let inventory = vec![
            disk("a", zfs("tank", "1234567")),
            disk("b", zfs("tank", "1234567")),
            disk("c", zfs("newer", "99")),
            disk("i", zfs("ahead", "98")),
            disk(
                "d",
                DiskRole::UnraidData {
                    filesystem: "xfs".into(),
                    encrypted: false,
                    unlocked: String::new(),
                },
            ),
            disk(
                "e",
                DiskRole::UnraidData {
                    filesystem: "btrfs".into(),
                    encrypted: false,
                    unlocked: String::new(),
                },
            ),
            disk("f", DiskRole::UnraidParity),
            disk(
                "g",
                DiskRole::UnraidFlash {
                    server_name: "demo1".into(),
                    shares: vec!["media".into()],
                    array_disks: vec![],
                    parity_disks: vec![],
                    cached_shares: vec![],
                },
            ),
            disk("h", DiskRole::Empty),
        ];
        let found = candidates(
            &inventory,
            &Runtime::default(),
            &Scan {
                pools: parse_zpool_scan(SCAN),
                taken: ["tank", "tank-2", "demo1"].map(str::to_owned).into(),
                shared_groups: BTreeSet::new(),
                btrfs: Vec::new(),
                encrypted: vec!["h".into()],
            },
        );
        let locked = found.iter().find(|c| c.kind == ImportKind::EncryptedDisks);
        assert!(locked.is_some_and(|c| c.recovery_key && !c.importable && c.disks == ["h"]));
        assert_eq!(found.len(), 5);
        let tank = &found[0];
        assert_eq!((tank.id.as_str(), tank.importable), ("zfs-1234567", true));
        assert_eq!(tank.disks, ["a", "b"]);
        assert_eq!(tank.import_name, "tank-3");
        assert_eq!(tank.notes[0], ImportNote::new("last-used-by", "truenas"));
        assert!(tank.adoptable);
        assert_eq!(tank.other_system.as_deref(), Some("truenas"));
        let ahead = found.iter().find(|c| c.id == "zfs-98").unwrap();
        assert!(ahead.importable && !ahead.adoptable);
        assert_eq!(ahead.adopt_refused, "features");
        for unfinished in ["replacing-0  ONLINE", "mirror-0  DEGRADED"] {
            let scan = parse_zpool_scan(&SCAN.replace("mirror-0  ONLINE", unfinished));
            assert_eq!(
                super::super::adopt::zfs_verdict(&scan[0]),
                ("incomplete", true)
            );
        }
        let newer = found.iter().find(|c| c.id == "zfs-99").unwrap();
        assert!(!newer.importable);
        assert!(
            newer.notes.iter().any(|n| n.id == "unsupported-features"),
            "{:?}",
            newer.notes
        );
        let unraid = found.iter().find(|c| c.id == "unraid").unwrap();
        assert_eq!(unraid.name, "demo1");
        assert_eq!(unraid.import_name, "demo1-2");
        assert_eq!(unraid.disks, ["d", "e"]);
        assert_eq!(unraid.untouched_disks, ["f"]);
        assert!(unraid.importable);

        // Imported already: shown as imported, not importable again.
        let runtime = Runtime {
            imports: vec![ActiveImport {
                id: "unraid".into(),
                zfs_pool: String::new(),
                zfs_original: String::new(),
                mounts: vec![],
                loops: vec![],
                volume_group: String::new(),
                readers: vec![],
                locked: vec![],
                adopt_refused: String::new(),
                other_system: false,
                recovery_key: false,
                unlocked: None,
                shares: vec![],
            }],
            last_change: BTreeMap::new(),
            split: BTreeMap::new(),
            locked_pools: Default::default(),
            not_started: None,
        };
        let found = candidates(&inventory, &runtime, &Scan::default());
        let unraid = found.iter().find(|c| c.id == "unraid").unwrap();
        assert!(unraid.imported && !unraid.importable);
        // A pool ZFS cannot see whole is not importable.
        assert!(
            !found
                .iter()
                .find(|c| c.id == "zfs-1234567")
                .unwrap()
                .importable
        );
    }

    #[test]
    fn import_identities() {
        let inventory = vec![disk(
            "d",
            DiskRole::UnraidData {
                filesystem: "xfs".into(),
                encrypted: false,
                unlocked: String::new(),
            },
        )];
        let planned = vec![import_disk(&inventory[0])];
        assert!(check_import_identities(&planned, &inventory).is_ok());
        let mut changed = inventory.clone();
        changed[0].role = DiskRole::UnraidData {
            filesystem: "btrfs".into(),
            encrypted: false,
            unlocked: String::new(),
        };
        assert_eq!(
            check_import_identities(&planned, &changed).unwrap_err().0,
            "plan-stale"
        );
        let mut swapped = inventory.clone();
        swapped[0].disk.serial = "OTHER".into();
        assert_eq!(
            check_import_identities(&planned, &swapped).unwrap_err().0,
            "plan-stale"
        );
    }
}
