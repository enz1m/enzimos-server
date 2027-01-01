//! Takes over a ZFS or Btrfs pool of another system for good, as it is: nothing is formatted,
//! upgraded or repaired.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use enzimos_server_protocol::{
    DiskRole, ImportCandidate, ImportKind, ImportNote, PoolKind, PoolLayout, PoolVdev, StorageDisk,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::encryption::LockedString;
use super::import::{self, ImportDisk, ScannedPool};
use super::keyed::{self, Unlocked};
use super::smart_pools::go_back;
use super::state::{ActiveImport, Durable, Leaving, LuksMember, ManagedPool, Runtime, StateFiles};
use super::{
    CACHE_FILE, POOL_ROOT, inventory, layout, mirror, param_str, pool_crypto, pools, run,
    set_aside, shares, silent, try_run,
};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

pub(super) const ENCRYPTED: &str = "encrypted";
const FEATURES: &str = "features";
pub(super) const INCOMPLETE: &str = "incomplete";
const COPIES: &str = "copies";

/// A Btrfs file system that no pool here uses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundBtrfs {
    pub uuid: String,
    pub label: String,
    /// How many disks it needs.
    pub total: usize,
    /// The connected ones: the disk's ID and the device the file system is on.
    pub devices: Vec<(String, String)>,
    /// Why it can only be looked at.
    pub refused: String,
    /// The encrypted disks that the devices are on.
    pub luks: Vec<LuksMember>,
}

/// The file systems in `btrfs filesystem show --raw`: UUID, label, disks it needs, devices.
pub(super) fn parse_show(shown: &str) -> Vec<(String, String, usize, Vec<String>)> {
    let mut found: Vec<(String, String, usize, Vec<String>)> = Vec::new();
    for line in shown.lines().map(str::trim) {
        if let Some((label, uuid)) = line
            .strip_prefix("Label: ")
            .and_then(|l| l.rsplit_once(" uuid: "))
        {
            let label = label.trim();
            let label = label.strip_prefix('\'').and_then(|l| l.strip_suffix('\''));
            found.push((
                uuid.trim().to_owned(),
                label.unwrap_or_default().to_owned(),
                0,
                Vec::new(),
            ));
        } else if let Some(last) = found.last_mut() {
            if let Some(rest) = line.strip_prefix("Total devices ") {
                let total = rest.split(' ').next().and_then(|n| n.parse().ok());
                last.2 = total.unwrap_or(0);
            }
            let devices = pools::btrfs_devices(line).into_iter();
            last.3
                .extend(devices.filter(|d| !d.2.is_empty()).map(|d| d.2.to_owned()));
        }
    }
    found
}

/// Whether every chunk of a chunk tree has its two copies on two disks.
fn is_mirrored(chunks: &str) -> bool {
    let mut kinds = chunks
        .lines()
        .filter_map(|l| l.split_once(" type "))
        .map(|(_, kind)| kind.trim())
        .filter(|k| {
            ["DATA", "METADATA", "SYSTEM"]
                .iter()
                .any(|t| k.starts_with(t))
        })
        .peekable();
    kinds.peek().is_some() && kinds.all(|k| k.split('|').any(|p| p == "RAID1"))
}

/// The other systems' Btrfs file systems on disks that nothing here uses. It reads them only.
pub fn scan_btrfs(durable: &Durable, inventory: &[StorageDisk]) -> Vec<FoundBtrfs> {
    let plain = |d: &StorageDisk| matches!(&d.role, DiskRole::PlainData { filesystem, .. } if filesystem == "btrfs");
    // It reads every disk, also one that doesn't answer.
    if !inventory.iter().any(plain) || !silent::disks().is_empty() {
        return Vec::new();
    }
    let shown = try_run("btrfs", &["filesystem", "show", "--raw"]).unwrap_or_default();
    parse_show(&shown)
        .into_iter()
        .filter(|(uuid, ..)| !durable.pools.iter().any(|p| &p.uuid == uuid))
        .filter_map(|(uuid, label, total, devices)| {
            let on = |device: &String| {
                let disk = layout::kernel_disk(device)?;
                inventory
                    .iter()
                    .find(|d| d.disk.name == disk && plain(d))
                    .map(|d| (d.disk.id.clone(), device.clone()))
            };
            let on_disks: Option<Vec<_>> = devices.iter().map(on).collect();
            let mut found = FoundBtrfs {
                uuid,
                label,
                total,
                devices: on_disks.filter(|d| !d.is_empty())?,
                refused: String::new(),
                luks: Vec::new(),
            };
            found.refused = why_not(&found).to_owned();
            Some(found)
        })
        .collect()
}

pub(super) fn why_not(found: &FoundBtrfs) -> &'static str {
    let kernel = |device: &str| std::fs::canonicalize(device).ok();
    let carriers = mirror::carriers(&found.uuid);
    if carriers.iter().any(|(_, number)| *number == 0) {
        return "replacing";
    }
    let numbers: BTreeSet<u64> = carriers.iter().map(|(_, number)| *number).collect();
    let all: BTreeSet<_> = carriers.iter().map(|(d, _)| kernel(d)).collect();
    let shown: BTreeSet<_> = found.devices.iter().map(|(_, d)| kernel(d)).collect();
    if numbers.len() < carriers.len() || all != shown {
        return COPIES;
    }
    let whole = |device: &str| {
        !found.luks.is_empty()
            || layout::kernel_disk(device).is_some_and(|disk| device == format!("/dev/{disk}"))
    };
    let shares_its_disk = |device: &str| {
        layout::kernel_disk(device).is_none_or(|disk| silent::parts(&disk).len() > 2)
    };
    let devices: Vec<&str> = found.devices.iter().map(|(_, d)| d.as_str()).collect();
    let tree = |name: &str| {
        let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", name];
        args.extend(&devices);
        try_run("btrfs", &args)
    };
    if devices.len() == found.total {
        // The new disk can be gone, so its header alone doesn't tell.
        match tree("dev").as_deref().map(go_back::replace_state) {
            None => return "layout",
            Some(Some("STARTED" | "SUSPENDED")) => return "replacing",
            Some(_) => {}
        }
    }
    match devices[..] {
        _ if devices.len() < found.total => "missing-disks",
        [only] if !whole(only) && shares_its_disk(only) => "partitions",
        [_] => "",
        _ if devices.iter().any(|d| !whole(d)) => "partitions",
        _ => {
            if !tree("chunk").is_some_and(|chunks| is_mirrored(&chunks)) {
                "layout"
            } else if !mirror::are_current(&found.uuid, &devices) {
                "older-disk"
            } else {
                ""
            }
        }
    }
}

pub fn btrfs_candidates(
    found: &[FoundBtrfs],
    runtime: &Runtime,
    taken: &BTreeSet<String>,
) -> Vec<ImportCandidate> {
    let unlocked = runtime.imports.iter().filter_map(|i| i.unlocked.as_ref());
    let unlocked = unlocked.filter(|u| !found.iter().any(|f| f.uuid == u.uuid));
    found
        .iter()
        .chain(unlocked)
        .map(|f| {
            let id = format!("btrfs-{}", f.uuid);
            let active = runtime.imports.iter().find(|i| i.id == id);
            let mut notes = Vec::new();
            if f.devices.len() < f.total {
                let connected = format!("{}/{}", f.devices.len(), f.total);
                notes.push(ImportNote::new("btrfs-missing", connected));
            }
            let import_name = import::free_name(&f.label, false, taken);
            ImportCandidate {
                id,
                kind: ImportKind::BtrfsPool,
                name: if f.label.is_empty() {
                    f.uuid.chars().take(8).collect()
                } else {
                    f.label.clone()
                },
                import_name,
                disks: f.devices.iter().map(|(id, _)| id.clone()).collect(),
                untouched_disks: Vec::new(),
                importable: active.is_none(),
                notes,
                imported: active.is_some(),
                shares: active
                    .map(|a| a.shares.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_default(),
                missing: Vec::new(),
                encrypted: false,
                unlocked: String::new(),
                locked_datasets: Vec::new(),
                adoptable: f.refused.is_empty(),
                adopt_refused: f.refused.clone(),
                other_system: None,
                recovery_key: !f.luks.is_empty(),
            }
        })
        .collect()
}

/// Opens a file system of another system to look at. Its log is left alone, and a missing disk
/// doesn't keep the rest closed.
pub fn mount_to_read(found: &FoundBtrfs, target: &str) -> Result<(), Refusal> {
    let mut base = "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5".to_owned();
    if found.devices.len() < found.total {
        base.push_str(",degraded");
    }
    let devices: Vec<String> = found.devices.iter().map(|(_, d)| d.clone()).collect();
    let options = mirror::options(&base, &devices);
    let args = ["-t", "btrfs", "-o", &options, &devices[0], target];
    run("import-failed", "mount", &args).map(|_| ())
}

/// What a pool in ZFS's scan says about taking it over: why it can't be, and whether another
/// system used it last.
pub fn zfs_verdict(scanned: &ScannedPool) -> (&'static str, bool) {
    // With `resilver` ZFS would go on copying to one of the disks.
    let whole =
        scanned.state == "ONLINE" && !scanned.incomplete && !scanned.status.contains("resilver");
    let refused = if import::unknown_features(scanned).is_some() {
        FEATURES
    } else if !whole {
        INCOMPLETE
    } else {
        ""
    };
    (refused, scanned.status.contains("another system"))
}

/// A ZFS pool as the labels on its disks have it now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ZfsMembers {
    /// The device of each number in the pool.
    pub(super) devices: BTreeMap<String, String>,
    /// The system that used it last.
    host: String,
}

/// Reads the labels of a ZFS pool's disks, and which caches and spares there are. Those don't
/// say what pool they belong to.
pub(super) fn zfs_members(guid: &str) -> Result<(ZfsMembers, Vec<String>), Refusal> {
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    let named = |name: &str| {
        let disk = layout::kernel_disk(&format!("/dev/{name}"));
        let link = disk.as_ref().and_then(|d| links.get(d));
        let part = std::fs::read_to_string(format!("/sys/class/block/{name}/partition"));
        let link = match (link, part) {
            (Some(link), Ok(part)) => Some(format!("{link}-part{}", part.trim())),
            (Some(link), Err(_)) if disk.as_deref() == Some(name) => Some(link.clone()),
            _ => None,
        };
        link.filter(|l| Path::new(l).exists())
            .unwrap_or_else(|| format!("/dev/{name}"))
    };
    let mut found: Vec<(String, String, u64, String)> = Vec::new();
    let mut spares = Vec::new();
    let devices = inventory::devices();
    for name in devices.iter().filter(|(_, kind)| *kind == "zfs_member") {
        let name = name.0;
        let disk = layout::kernel_disk(&format!("/dev/{name}"));
        let path = format!("/dev/{name}");
        let Some(label) = silent::output(disk.as_deref(), "zdb", &["-l", &path]) else {
            continue;
        };
        let label = String::from_utf8_lossy(&label.stdout).into_owned();
        let value = |key: &str| label.lines().find_map(|l| l.trim().strip_prefix(key));
        match (value("pool_guid: "), value("guid: ")) {
            (Some(pool), Some(own)) if pool == guid => found.push((
                name.clone(),
                own.to_owned(),
                value("txg: ").and_then(|t| t.parse().ok()).unwrap_or(0),
                value("hostname: ")
                    .unwrap_or_default()
                    .trim_matches('\'')
                    .to_owned(),
            )),
            (None, Some(_)) => spares.push(named(name)),
            _ => {}
        }
    }
    let uppers: Vec<String> = found.iter().map(|(name, ..)| name.clone()).collect();
    found.retain(|(name, ..)| !uppers.iter().any(|u| inventory::is_below(name, u)));
    let mut members = ZfsMembers {
        host: found
            .iter()
            .max_by_key(|(_, _, txg, _)| *txg)
            .map(|(.., host)| host.clone())
            .unwrap_or_default(),
        ..ZfsMembers::default()
    };
    for (name, own, ..) in &found {
        if members.devices.insert(own.clone(), named(name)).is_some() {
            return Err(why(COPIES));
        }
    }
    Ok((members, spares))
}

/// The folders at the top of a pool from another system that are no datasets, as `pool/folder`.
pub fn folders(durable: &Durable, pool: &ManagedPool, datasets: &[String]) -> Vec<String> {
    let root = format!("{POOL_ROOT}/{}", pool.name);
    if !durable.foreign.contains(&pool.name)
        || super::unreadable::is(&pool.name)
        || !super::mounted_at(&root)
    {
        return Vec::new();
    }
    let top = std::fs::metadata(&root).map(|m| m.dev()).ok();
    super::cache::folders(&pool.name)
        .into_iter()
        .filter(|f| {
            // A Btrfs subvolume with a name that no dataset can have here is one as well.
            pool.kind == PoolKind::Btrfs
                || std::fs::symlink_metadata(format!("{root}/{f}"))
                    .map(|m| m.dev())
                    .ok()
                    == top
        })
        .map(|f| format!("{}/{f}", pool.name))
        .filter(|f| !datasets.contains(f) && !enzimos_server_vms::names::is_reserved_dataset(f))
        .collect()
}

/// `pool-import`: `{candidate, name, otherSystem?: host}`: the system the person was told that
/// used the pool last, and says is off. An encrypted pool needs `prepId` from `import-key`.
pub struct PoolImport {
    pub state: StateFiles,
}

impl Provider for PoolImport {
    fn name(&self) -> &'static str {
        "pool-import"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let name = param_str(params, "name")?;
        let durable = self.state.durable_checked()?;
        let inventory = inventory::gather(&durable)?;
        let confirmed = params["otherSystem"].as_str();
        let key = keyed::peek(params)?;
        let key = key.as_ref();
        let found = check(&self.state, &durable, &inventory, id, name, confirmed, key)?;
        if let (Some(guid), Some(members)) = (id.strip_prefix("zfs-"), &found.zfs)
            && !found.candidate.imported
        {
            keyed::check_zfs(guid, members, key)?;
        }
        let ids = &found.candidate.disks;
        let disks: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| ids.contains(&d.disk.id))
            .map(import::import_disk)
            .collect();
        let mut plan = json!({
            "candidate": id,
            "name": name,
            "formerName": found.candidate.name,
            "path": format!("{POOL_ROOT}/{name}"),
            "disks": disks,
            "otherSystem": found.candidate.other_system,
            "members": found.zfs,
            "adoptsPool": true,
            "stepIds": ["pool-import-check", "pool-import-take", "pool-import-open"],
        });
        keyed::note(params, &mut plan);
        Ok(plan)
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

struct Checked {
    candidate: ImportCandidate,
    btrfs: Option<FoundBtrfs>,
    /// Keeps the disks of an encrypted pool unlocked meanwhile.
    unlocked: Option<Unlocked>,
    zfs: Option<ZfsMembers>,
}

fn check(
    state: &StateFiles,
    durable: &Durable,
    inventory: &[StorageDisk],
    id: &str,
    name: &str,
    confirmed: Option<&str>,
    key: Option<&LockedString>,
) -> Result<Checked, Refusal> {
    let runtime = state.runtime();
    let mut scan = import::scan(durable, inventory);
    let unlocked = match key.filter(|_| id.starts_with("btrfs-")) {
        Some(key) => Some(keyed::look(&runtime, inventory, id, key)?),
        None => None,
    };
    scan.btrfs.extend(unlocked.iter().map(|u| u.found.clone()));
    let mut candidate = import::candidates(inventory, &runtime, &scan)
        .into_iter()
        .find(|c| c.id == id && matches!(c.kind, ImportKind::ZfsPool | ImportKind::BtrfsPool))
        .ok_or_else(|| Refusal("not-found", format!("nothing to import named {id}")))?;
    let leaving = |p: &ManagedPool| [format!("zfs-{}", p.pool_guid), format!("btrfs-{}", p.uuid)];
    if (durable.leaving.iter()).any(|l| leaving(&l.pool).iter().any(|l| l == id)) {
        return Err(super::release::unfinished(&candidate.name));
    }
    pools::check_name(name)?;
    let own = candidate.imported && candidate.kind == ImportKind::ZfsPool;
    if !(own && candidate.import_name == name) {
        pools::check_name_free(durable, name)?;
    }
    // A pool of a server like this one opens with a missing disk, as it would there.
    let damaged = key.is_some() && candidate.adopt_refused == INCOMPLETE;
    if !candidate.adoptable && !damaged {
        return Err(refusal(&candidate));
    }
    if candidate.recovery_key && key.is_none() {
        return Err(keyed::needs_key());
    }
    let mut zfs = None;
    if let Some(guid) = id.strip_prefix("zfs-") {
        // One of its disks can have failed since it was opened to look at.
        let health = ["list", "-H", "-o", "health", &candidate.import_name];
        if own && key.is_none() && run("import-failed", "zpool", &health)?.trim() != "ONLINE" {
            return Err(why(INCOMPLETE));
        }
        let (members, _) = zfs_members(guid)?;
        if candidate.other_system.is_some() {
            candidate.other_system = Some(members.host.clone());
        }
        zfs = Some(members);
    }
    if let Some(host) = &candidate.other_system
        && confirmed != Some(host)
    {
        // The next look at the pools shows the system that it is now.
        inventory::forget_labels();
        return Err(other_system(host));
    }
    for disk in inventory
        .iter()
        .filter(|d| candidate.disks.contains(&d.disk.id))
    {
        if disk.by_id.is_empty() {
            return Err(Refusal("disk-no-identity", disk.disk.model.clone()));
        }
        if disk.identity_shared {
            return Err(super::erase::shared_identity(disk));
        }
        durable.refuse_vm_disk(disk)?;
    }
    scan.btrfs.retain(|f| id == format!("btrfs-{}", f.uuid));
    Ok(Checked {
        candidate,
        btrfs: scan.btrfs.pop(),
        unlocked,
        zfs,
    })
}

fn refusal(candidate: &ImportCandidate) -> Refusal {
    if candidate.adopt_refused.is_empty() {
        let why = candidate.notes.iter();
        let why = why.map(|n| format!("{} {}", n.id, n.value));
        return Refusal("not-importable", why.collect::<Vec<_>>().join("; "));
    }
    why(&candidate.adopt_refused)
}

pub(super) fn why(reason: &str) -> Refusal {
    let (code, why) = match reason {
        ENCRYPTED => ("import-refused-encrypted", "the pool has encrypted folders"),
        FEATURES => (
            "import-refused-features",
            "the pool uses ZFS features this server doesn't know",
        ),
        INCOMPLETE => (
            "import-refused-incomplete",
            "a disk of the pool is missing, being replaced or not up to date",
        ),
        "missing-disks" => ("import-refused-missing-disks", "a disk is missing"),
        "partitions" => (
            "import-refused-partitions",
            "the pool shares a disk with something else",
        ),
        "layout" => (
            "import-refused-layout",
            "not everything on the pool has a copy on a second disk",
        ),
        "older-disk" => (
            "import-refused-older-disk",
            "one of the disks holds older files than the others",
        ),
        "replacing" => (
            "import-refused-replacing",
            "the replacement of a disk isn't finished",
        ),
        COPIES => (
            "import-refused-copies",
            "two connected disks are the same part of the pool",
        ),
        _ => ("not-importable", reason),
    };
    Refusal(
        code,
        format!("{why}; the pool can only be imported read-only"),
    )
}

fn other_system(host: &str) -> Refusal {
    let host = if host.is_empty() {
        "another system"
    } else {
        host
    };
    Refusal(
        "import-refused-other-system",
        format!(
            "the pool was last used by {host} and not exported there; confirm that {host} is turned off"
        ),
    )
}

fn adopt(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "candidate")?;
    let name = param_str(plan, "name")?;
    let disks: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    progress("pool-import-check");
    let durable = state.durable_checked()?;
    let mut inventory = inventory::gather(&durable)?;
    import::check_import_identities(&disks, &inventory)?;
    let key = keyed::take(plan)?;
    let key = key.as_ref();
    let reviewed = |inventory: &[StorageDisk]| {
        let host = plan["otherSystem"].as_str();
        let found = check(state, &durable, inventory, id, name, host, key)?;
        let same = found.candidate.disks.len() == disks.len()
            && disks.iter().all(|d| found.candidate.disks.contains(&d.id))
            && json!(found.zfs) == plan["members"]
            && json!(found.candidate.other_system) == plan["otherSystem"];
        if !same {
            return Err(Refusal(
                "plan-stale",
                format!("{} changed since the review", found.candidate.name),
            ));
        }
        Ok(found)
    };
    let mut found = reviewed(&inventory)?;
    if let Some(active) = state.runtime().imports.into_iter().find(|i| i.id == id) {
        progress("unsharing");
        close(state, active)?;
        // Another system can have had the disks while the pool was only looked at.
        inventory = inventory::gather(&durable)?;
        import::check_import_identities(&disks, &inventory)?;
        found = reviewed(&inventory)?;
    }
    progress("pool-import-take");
    let (pool, outside) = if let Some(guid) = id.strip_prefix("zfs-") {
        take_zfs(state, &found, guid, name, &inventory, key)?
    } else {
        // The disks are only unlocked to read until here.
        drop(found.unlocked.take());
        let found = found
            .btrfs
            .ok_or_else(|| Refusal("plan-stale", id.to_owned()))?;
        let pool = match key {
            Some(key) => {
                let opened = keyed::open_for_use(&found, name, key)?;
                let pool = take_btrfs(state, &opened.found, name)?;
                opened.keep_open();
                pool
            }
            None => take_btrfs(state, &found, name)?,
        };
        (pool, Vec::new())
    };
    progress("pool-import-open");
    if pool.kind == PoolKind::Zfs
        && let Err(e) = run("command-failed", "zpool", &["set", CACHE_FILE, name])
    {
        tracing::warn!(pool = name, %e, "the pool opens later at the next start");
    }
    shares::apply(state)?;
    Ok(json!({ "pool": name, "outside": outside }))
}

/// Ends a read-only import. When the pool is still in use it goes on.
fn close(state: &StateFiles, active: ActiveImport) -> Result<(), Refusal> {
    let id = active.id.clone();
    state.update_runtime(|r| {
        r.imports.retain(|i| i.id != id);
        Ok(())
    })?;
    let problems = match shares::apply(state) {
        Ok(()) => import::release_mounts(&active),
        Err(e) => vec![e.1],
    };
    if problems.is_empty() {
        return Ok(());
    }
    let _ = state.update_runtime(|r| {
        r.imports.push(active.clone());
        Ok(())
    });
    let _ = shares::apply(state);
    Err(Refusal(
        "import-refused-in-use",
        format!(
            "the read-only import is still in use: {}",
            problems.join("; ")
        ),
    ))
}

fn record(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    state.update_durable(|s| {
        s.pools.push(pool.clone());
        s.foreign.insert(pool.name.clone());
        Ok(())
    })
}

/// Which layout to show for the data disks: with several, the one that protects least.
fn layout_of(vdevs: &[PoolVdev]) -> PoolLayout {
    let of = |v: &PoolVdev| match v.kind.as_str() {
        "mirror" => PoolLayout::Mirror,
        "raidz1" => PoolLayout::Raidz1,
        "raidz2" | "raidz3" => PoolLayout::Raidz2,
        _ if v.name.starts_with("draid2") || v.name.starts_with("draid3") => PoolLayout::Raidz2,
        _ if v.name.starts_with("draid") => PoolLayout::Raidz1,
        _ => PoolLayout::Single,
    };
    let data: Vec<PoolLayout> = vdevs.iter().filter(|v| v.role == "data").map(of).collect();
    [PoolLayout::Single, PoolLayout::Mirror, PoolLayout::Raidz1]
        .into_iter()
        .find(|l| data.contains(l))
        .unwrap_or(PoolLayout::Raidz2)
}

/// Which system ZFS says used a pool last, from its refusal to import the pool.
fn refused_for(said: &str) -> Option<&str> {
    let (_, rest) = said.split_once("ast accessed by ")?;
    let host = rest.split_once(" (hostid").map_or(rest, |(host, _)| host);
    Some(if host == "<unknown>" { "" } else { host.trim() })
}

/// A pool that is imported read-only under another name for a moment. Nothing is written to it.
pub(super) struct Glimpse(pub(super) String);

impl Glimpse {
    pub(super) fn of(guid: &str, members: &ZfsMembers) -> Result<Self, Refusal> {
        let name = format!("enzimos-look-{guid}");
        let mut args = vec![
            "import",
            "-N",
            "-f",
            "-o",
            "readonly=on",
            "-o",
            "cachefile=none",
        ];
        args.extend(members.devices.values().flat_map(|d| ["-d", d.as_str()]));
        args.extend(["-t", guid, &name]);
        run("import-failed", "zpool", &args)?;
        Ok(Self(name))
    }
}

impl Drop for Glimpse {
    fn drop(&mut self) {
        if let Err(e) = super::export_pool("release-failed", &self.0) {
            tracing::warn!(pool = self.0, %e, "it is still open read-only");
        }
    }
}

/// Whether a pool has datasets that need a key.
pub(super) fn has_locked(pool: &str) -> Result<bool, Refusal> {
    let keys = ["get", "-H", "-r", "-o", "value", "keystatus", pool];
    let keys = run("import-failed", "zfs", &keys)?;
    Ok(keys.lines().any(|k| k != "-"))
}

fn managed(name: &str, layout: PoolLayout, guid: &str) -> ManagedPool {
    ManagedPool {
        name: name.to_owned(),
        kind: PoolKind::Zfs,
        layout,
        disks: Vec::new(),
        uuid: String::new(),
        datasets: Vec::new(),
        array: None,
        encrypted: false,
        tpm_auto_unlock: false,
        pool_guid: guid.to_owned(),
        luks_members: Vec::new(),
    }
}

fn take_zfs(
    state: &StateFiles,
    found: &Checked,
    guid: &str,
    name: &str,
    inventory: &[StorageDisk],
    key: Option<&LockedString>,
) -> Result<(ManagedPool, Vec<set_aside::SetAside>), Refusal> {
    let stale = |why: &str| Refusal("plan-stale", format!("{}: {why}", found.candidate.name));
    silent::hide();
    // Only from the disks that were reviewed.
    let (members, spares) = zfs_members(guid)?;
    if found.zfs.as_ref() != Some(&members) {
        inventory::forget_labels();
        return Err(stale("its disks changed"));
    }
    let from: Vec<&str> = members
        .devices
        .values()
        .chain(&spares)
        .flat_map(|device| ["-d", device])
        .collect();
    let seen = run("import-failed", "zpool", &[&["import"], &from[..]].concat())?;
    let seen = import::parse_zpool_scan(&seen);
    let seen = seen.iter().find(|p| p.guid == guid);
    let (refused, _) = seen.map_or((INCOMPLETE, false), zfs_verdict);
    let damaged = key.is_some() && refused == INCOMPLETE;
    if !refused.is_empty() && !damaged {
        return Err(why(refused));
    }
    let former = found.candidate.name.as_str();
    keyed::check_zfs(guid, &members, key)?;
    let import = |force: &[&str]| {
        let mut args = [&["import", "-N", "-o", "cachefile=none"], force, &from[..]].concat();
        args.push(guid);
        if name != former {
            args.push(name);
        }
        run("import-failed", "zpool", &args)
    };
    if let Err(e) = import(&[]) {
        let Some(host) = refused_for(&e.1) else {
            return Err(e);
        };
        if found.candidate.other_system.as_deref() != Some(host) {
            inventory::forget_labels();
            return Err(other_system(host));
        }
        import(&["-f"])?;
    }
    let taken = (|| {
        let health = run(
            "import-failed",
            "zpool",
            &["list", "-H", "-o", "health", name],
        )?;
        let (vdevs, _) = layout::vdevs(name);
        // The status names whole disks. The partitions are the ones it was imported from.
        let kernel = |d: &String| layout::kernel_disk(d);
        let reviewed: BTreeSet<_> = members
            .devices
            .values()
            .chain(&spares)
            .map(kernel)
            .collect();
        let used = vdevs.iter().flat_map(|v| &v.disks);
        if health.trim() != "ONLINE" && !damaged
            || used.clone().any(|d| !reviewed.contains(&kernel(d)))
        {
            let used: Vec<_> = used.collect();
            return Err(stale(&format!(
                "it opened {} with other disks: {used:?} instead of {reviewed:?}",
                health.trim()
            )));
        }
        let mut disks: Vec<String> = Vec::new();
        for disk in used.filter_map(|d| layout::kernel_disk(d)) {
            let known = inventory.iter().find(|d| d.disk.name == disk);
            if let Some(d) = known.filter(|d| !disks.contains(&d.disk.id)) {
                disks.push(d.disk.id.clone());
            }
        }
        let mut pool = ManagedPool {
            disks,
            ..managed(name, layout_of(&vdevs), guid)
        };
        if let Some(key) = key {
            pool.encrypted = true;
            pool_crypto::take_zfs_key(state, &pool, key)?;
        }
        let canmount = if pool.encrypted { "noauto" } else { "on" };
        set_aside::bring_home(name, former, canmount)?;
        let outside = set_aside::mount_others(name, None, !pool.encrypted)?;
        record(state, &pool)?;
        Ok((pool, outside))
    })();
    if taken.is_err()
        && let Err(e) = super::export_pool("internal", name)
            .and_then(|()| set_aside::give_back(name, guid, former))
    {
        tracing::error!(pool = name, %e, "it gets its former settings back later");
        let disks: BTreeSet<_> = (members.devices.values())
            .filter_map(|d| layout::kernel_disk(d))
            .collect();
        let pool = ManagedPool {
            disks: (inventory.iter().filter(|d| disks.contains(&d.disk.name)))
                .map(|d| d.disk.id.clone())
                .collect(),
            ..managed(name, PoolLayout::Single, guid)
        };
        let leaving = Leaving::new(pool, Some(former.to_owned()));
        state.update_durable(|s| {
            s.leaving.push(leaving);
            Ok(())
        })?;
    }
    taken
}

/// Mounts a file system of another system for the first time: as it is, with exactly the devices
/// that were reviewed. What stops that is not cleared away.
fn open_first(found: &FoundBtrfs, name: &str) -> Result<(), Refusal> {
    let refused = why_not(found);
    if !refused.is_empty() {
        return Err(why(refused));
    }
    if !mirror::mounted_devices(&found.uuid).is_empty() {
        return Err(Refusal(
            "import-refused-in-use",
            format!("{} is already open", found.uuid),
        ));
    }
    let devices: Vec<String> = found.devices.iter().map(|(_, d)| d.clone()).collect();
    let kernel = |d: &String| {
        let real = std::fs::canonicalize(d).ok()?;
        Some(real.file_name()?.to_string_lossy().into_owned())
    };
    let mut reviewed: Vec<Option<String>> = devices.iter().map(kernel).collect();
    reviewed.sort_unstable();
    let options = mirror::options_for(true);
    mirror::forget()?;
    mirror::mount_disks(name, &options, &devices)?;
    let live = mirror::mounted_devices(&found.uuid);
    if live.into_iter().map(Some).collect::<Vec<_>>() != reviewed {
        return Err(Refusal(
            "plan-stale",
            format!("{} opened with other disks", found.uuid),
        ));
    }
    pools::remove_unit(name)
}

fn take_btrfs(state: &StateFiles, found: &FoundBtrfs, name: &str) -> Result<ManagedPool, Refusal> {
    let mut pool = ManagedPool {
        name: name.to_owned(),
        kind: PoolKind::Btrfs,
        layout: if found.devices.len() > 1 {
            PoolLayout::Mirror
        } else {
            PoolLayout::Single
        },
        disks: found.devices.iter().map(|(id, _)| id.clone()).collect(),
        uuid: found.uuid.clone(),
        datasets: Vec::new(),
        array: None,
        encrypted: !found.luks.is_empty(),
        tpm_auto_unlock: false,
        pool_guid: String::new(),
        luks_members: found.luks.clone(),
    };
    let path = format!("{POOL_ROOT}/{name}");
    let taken = open_first(found, name).and_then(|()| {
        // The top of every Btrfs subvolume has this number.
        let subvolume = |f: &String| {
            super::valid_name(f)
                && std::fs::symlink_metadata(format!("{path}/{f}")).is_ok_and(|m| m.ino() == 256)
        };
        pool.datasets = super::cache::folders(name)
            .into_iter()
            .filter(subvolume)
            .map(|f| format!("{name}/{f}"))
            .collect();
        record(state, &pool)
    });
    if let Err(e) = taken {
        let _ = try_run("umount", &[&path]);
        let _ = std::fs::remove_dir(&path);
        return Err(e);
    }
    crate::vms::on_pool::adopt_library(name);
    Ok(pool)
}
