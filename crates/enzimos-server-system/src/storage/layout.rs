//! Changing how a pool is built: a read cache, a special vdev, more disks,
//! RAIDZ expansion, and deleting the pool.
//!
//! ZFS keeps three kinds of extra disks apart. A cache (L2ARC) only holds
//! copies of data, so losing it loses nothing and one disk is enough. A
//! special vdev holds the pool's metadata and small files: losing it loses
//! the pool, so it is only added as a mirror. Data vdevs add space and match
//! the pool's redundancy.

use enzimos_server_protocol::{DiskRole, PoolKind, PoolLayout, PoolVdev, StorageDisk};
use serde_json::{Value, json};

use super::pools::{PlannedDisk, capacity, check_identities, select_empty};
use super::state::{ManagedPool, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, try_run};
use crate::apps::Apps;
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// ZFS's names for the classes of vdevs, as `zpool status` lists them.
pub const CLASSES: &[(&str, &str)] = &[
    ("special", "special"),
    ("cache", "cache"),
    ("logs", "log"),
    ("spares", "spare"),
    ("dedup", "dedup"),
];

/// Files up to this size go to a special vdev with the metadata.
const SMALL_BLOCKS: &str = "64K";

/// The pool's vdevs and what it is busy with, from `zpool status -P`.
pub fn parse_status(status: &str, pool: &str) -> (Vec<PoolVdev>, Option<String>) {
    let mut vdevs: Vec<PoolVdev> = Vec::new();
    let mut activity = None;
    let mut in_config = false;
    let mut role = "data";
    for line in status.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("scan:")
            .or_else(|| trimmed.strip_prefix("expand:"))
            && rest.contains("in progress")
        {
            activity = Some(rest.trim().to_owned());
        }
        if !in_config {
            in_config = trimmed.starts_with("NAME") && trimmed.contains("STATE");
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        let body = line.trim_start_matches('\t');
        let depth = (body.len() - body.trim_start_matches(' ').len()) / 2;
        let name = trimmed.split_whitespace().next().unwrap_or_default();
        match depth {
            0 => {
                role = if name == pool {
                    "data"
                } else {
                    CLASSES
                        .iter()
                        .find(|(class, _)| *class == name)
                        .map_or("data", |(_, r)| r)
                };
            }
            1 => {
                let kind = vdev_kind(name);
                vdevs.push(PoolVdev {
                    role: role.into(),
                    kind: kind.into(),
                    name: name.into(),
                    disks: if kind == "disk" {
                        vec![whole_disk(name)]
                    } else {
                        Vec::new()
                    },
                });
            }
            // Members, and the disks of a replacement in progress below them.
            _ if name.starts_with('/') => {
                if let Some(vdev) = vdevs.last_mut() {
                    vdev.disks.push(whole_disk(name));
                }
            }
            _ => {}
        }
    }
    (vdevs, activity)
}

fn vdev_kind(name: &str) -> &'static str {
    let base = name.rsplit_once('-').map_or(name, |(base, _)| base);
    match base {
        "mirror" => "mirror",
        "raidz1" | "raidz" => "raidz1",
        "raidz2" => "raidz2",
        "raidz3" => "raidz3",
        _ => "disk",
    }
}

/// A member's path without ZFS's partition suffix: the disk's by-id path.
fn whole_disk(path: &str) -> String {
    match path.rsplit_once("-part") {
        Some((disk, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => disk.into(),
        _ => path.into(),
    }
}

/// The vdevs of a ZFS pool now.
pub fn vdevs(pool: &str) -> (Vec<PoolVdev>, Option<String>) {
    try_run("zpool", &["status", "-P", pool]).map_or((Vec::new(), None), |s| parse_status(&s, pool))
}

fn find_pool(state: &StateFiles, name: &str) -> Result<ManagedPool, Refusal> {
    state
        .durable()
        .pools
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.into()))
}

fn ids(params: &Value) -> Result<Vec<String>, Refusal> {
    serde_json::from_value(params["disks"].clone())
        .map_err(|_| Refusal("request-invalid", "disks is a list of disk ids".into()))
}

fn paths(disks: &[PlannedDisk]) -> impl Iterator<Item = String> + '_ {
    disks.iter().map(|d| d.by_id.clone())
}

/// What `pool-add` runs: `zpool add` with the vdev, then the settings that
/// go with it.
pub fn add_commands(
    pool: &ManagedPool,
    role: &str,
    disks: &[PlannedDisk],
) -> Result<Vec<Vec<String>>, Refusal> {
    let name = pool.name.as_str();
    let n = disks.len();
    let zpool_add = |group: &[&str]| {
        let mut c: Vec<String> = ["zpool", "add", "-o", "ashift=12", name]
            .map(String::from)
            .into();
        c.extend(group.iter().map(|s| s.to_string()));
        c.extend(paths(disks));
        c
    };
    let refuse = |why: &str| Err(Refusal("request-invalid", why.into()));
    if pool.kind == PoolKind::Btrfs {
        if role != "data" {
            return refuse("only ZFS pools take a cache or special disks");
        }
        let mut add: Vec<String> = ["btrfs", "device", "add", "-f"].map(String::from).into();
        add.extend(paths(disks));
        add.push(format!("{POOL_ROOT}/{name}"));
        // Spread what is there over the new disks, in the background.
        let balance = ["btrfs", "balance", "start", "--bg", "--full-balance"]
            .map(String::from)
            .into_iter()
            .chain([format!("{POOL_ROOT}/{name}")])
            .collect();
        return Ok(vec![add, balance]);
    }
    if pool.kind != PoolKind::Zfs {
        return refuse("an adopted array grows by adopting disks, not here");
    }
    let autoexpand: Vec<String> = ["zpool", "set", "autoexpand=on", name]
        .map(String::from)
        .into();
    match role {
        "cache" if n >= 1 => Ok(vec![zpool_add(&["cache"])]),
        "cache" => refuse("a cache needs a disk"),
        "special" if n == 2 || n == 3 => Ok(vec![
            zpool_add(&["special", "mirror"]),
            [
                "zfs",
                "set",
                &format!("special_small_blocks={SMALL_BLOCKS}"),
                name,
            ]
            .map(String::from)
            .into(),
        ]),
        "special" => refuse("a special vdev is a mirror of two or three disks"),
        "data" => {
            let group: &[&str] = match pool.layout {
                PoolLayout::Single if n == 1 => &[],
                PoolLayout::Mirror if n == 2 => &["mirror"],
                PoolLayout::Raidz1 if n >= 3 => &["raidz1"],
                PoolLayout::Raidz2 if n >= 4 => &["raidz2"],
                PoolLayout::Single => return refuse("add one disk at a time"),
                PoolLayout::Mirror => return refuse("add a pair of disks"),
                PoolLayout::Raidz1 => return refuse("add at least three disks"),
                PoolLayout::Raidz2 => return refuse("add at least four disks"),
                _ => return refuse("this pool cannot grow here"),
            };
            Ok(vec![zpool_add(group), autoexpand])
        }
        _ => refuse("role is data, cache or special"),
    }
}

/// `pool-add`: `{pool, role: data | cache | special, disks: [id]}`.
pub struct PoolAdd {
    pub state: StateFiles,
}

impl Provider for PoolAdd {
    fn name(&self) -> &'static str {
        "pool-add"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find_pool(&self.state, param_str(params, "pool")?)?;
        let role = param_str(params, "role")?;
        if super::health::pool_busy(&pool.name) {
            return Err(Refusal(
                "operation-running",
                format!("{} is busy with a check or a replacement", pool.name),
            ));
        }
        let inventory = inventory::gather(&self.state.durable())?;
        let disks = select_empty(&ids(params)?, &inventory)?;
        let commands = add_commands(&pool, role, &disks)?;
        let sizes: Vec<u64> = disks.iter().map(|d| d.size_bytes).collect();
        let added = match role {
            "data" if pool.kind == PoolKind::Zfs => capacity(PoolKind::Zfs, pool.layout, &sizes)?,
            "data" => {
                sizes.iter().sum::<u64>()
                    / if pool.layout == PoolLayout::Mirror {
                        2
                    } else {
                        1
                    }
            }
            _ => 0,
        };
        Ok(json!({
            "pool": pool.name,
            "role": role,
            "disks": disks,
            "addedBytes": added,
            "commands": commands,
            "erases": "Everything on these disks is replaced.",
            "noRedundancy": role == "data" && pool.layout == PoolLayout::Single,
            "specialRisk": role == "special",
            "cacheSafe": role == "cache",
            "stepIds": ["checking-disks", "pool-add"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || add(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn add(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let pool = find_pool(state, param_str(plan, "pool")?)?;
    let role = param_str(plan, "role")?;
    let disks: Vec<PlannedDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    progress("checking-disks");
    check_identities(&disks, &inventory::gather(&state.durable())?)?;
    if pool.kind == PoolKind::Zfs
        && let (_, Some(busy)) = vdevs(&pool.name)
    {
        return Err(Refusal("operation-running", busy));
    }
    // From the checked plan values, never from a stored command list.
    let commands = add_commands(&pool, role, &disks)?;
    progress("pool-add");
    for disk in &disks {
        run("command-failed", "wipefs", &["--all", &disk.by_id])?;
    }
    let Some((first, rest)) = commands.split_first() else {
        return Err(Refusal("plan-invalid", "nothing to do".into()));
    };
    let args: Vec<&str> = first[1..].iter().map(String::as_str).collect();
    run("command-failed", &first[0], &args)?;
    // The disks are in the pool now, whatever follows: recorded at once.
    state.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool.name) {
            p.disks.extend(disks.iter().map(|d| d.id.clone()));
        }
        Ok(())
    })?;
    for command in rest {
        let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
        run("command-failed", &command[0], &args).map_err(|e| {
            Refusal(
                e.0,
                format!(
                    "the disks joined {}, but finishing up failed: {}",
                    pool.name, e.1
                ),
            )
        })?;
    }
    Ok(json!({ "pool": pool.name, "added": disks.len() }))
}

/// `pool-attach`: `{pool, vdev, disk}`. Widens a RAIDZ vdev by one disk
/// (RAIDZ expansion), or attaches a disk to a lone disk or a mirror, which
/// makes or widens a mirror. ZFS copies in the background.
pub struct PoolAttach {
    pub state: StateFiles,
}

fn attach_target<'a>(vdevs: &'a [PoolVdev], name: &str) -> Result<&'a PoolVdev, Refusal> {
    vdevs
        .iter()
        .find(|v| v.role == "data" && v.name == name)
        .ok_or_else(|| Refusal("plan-stale", format!("ZFS does not list {name}")))
}

impl Provider for PoolAttach {
    fn name(&self) -> &'static str {
        "pool-attach"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find_pool(&self.state, param_str(params, "pool")?)?;
        if pool.kind != PoolKind::Zfs {
            return Err(Refusal(
                "pool-unsupported",
                "only ZFS pools expand this way".into(),
            ));
        }
        let (vdevs, activity) = vdevs(&pool.name);
        if let Some(busy) = activity {
            return Err(Refusal("operation-running", busy));
        }
        let target = attach_target(&vdevs, param_str(params, "vdev")?)?.clone();
        let inventory = inventory::gather(&self.state.durable())?;
        let disk = select_empty(&[param_str(params, "disk")?.to_owned()], &inventory)?.remove(0);
        let smallest = target
            .disks
            .iter()
            .filter_map(|path| inventory.iter().find(|d| &d.by_id == path))
            .map(|d| d.disk.size_bytes)
            .min()
            .unwrap_or(0);
        if disk.size_bytes < smallest {
            return Err(Refusal(
                "request-invalid",
                format!("{} is smaller than the disks it joins", disk.model),
            ));
        }
        let raidz = target.kind.starts_with("raidz");
        // A lone disk or a mirror: name one member; RAIDZ: the vdev itself.
        let vdev_arg = if raidz {
            target.name.clone()
        } else {
            target.disks[0].clone()
        };
        let added = if raidz { smallest } else { 0 };
        Ok(json!({
            "pool": pool.name,
            "vdev": target.name,
            "vdevKind": target.kind,
            "disks": [disk],
            "addedBytes": added,
            "commands": [["zpool", "set", "autoexpand=on", &pool.name], ["zpool", "attach", &pool.name, &vdev_arg, &disk.by_id]],
            "erases": "Everything on this disk is replaced.",
            "expands": raidz,
            "mirrors": !raidz,
            "stepIds": ["checking-disks", if raidz { "pool-expand" } else { "pool-mirror" }],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let pool = find_pool(&state, param_str(&plan, "pool")?)?;
                let disks: Vec<PlannedDisk> = serde_json::from_value(plan["disks"].clone())
                    .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
                let [disk] = disks.as_slice() else {
                    return Err(Refusal("plan-invalid", "one disk".into()));
                };
                progress("checking-disks");
                check_identities(&disks, &inventory::gather(&state.durable())?)?;
                let (vdevs, activity) = vdevs(&pool.name);
                if let Some(busy) = activity {
                    return Err(Refusal("operation-running", busy));
                }
                let target = attach_target(&vdevs, param_str(&plan, "vdev")?)?;
                if target.kind != param_str(&plan, "vdevKind")? {
                    return Err(Refusal("plan-stale", "the vdev changed".into()));
                }
                let raidz = target.kind.starts_with("raidz");
                let vdev_arg = if raidz {
                    target.name.clone()
                } else {
                    target.disks[0].clone()
                };
                progress(if raidz { "pool-expand" } else { "pool-mirror" });
                run("command-failed", "wipefs", &["--all", &disk.by_id])?;
                run(
                    "command-failed",
                    "zpool",
                    &["set", "autoexpand=on", &pool.name],
                )?;
                run(
                    "attach-failed",
                    "zpool",
                    &["attach", &pool.name, &vdev_arg, &disk.by_id],
                )?;
                state.update_durable(|s| {
                    if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool.name) {
                        p.disks.push(disk.id.clone());
                        // A lone disk with a second one is a mirror now.
                        if p.layout == PoolLayout::Single
                            && target.kind == "disk"
                            && vdevs.iter().filter(|v| v.role == "data").count() == 1
                        {
                            p.layout = PoolLayout::Mirror;
                        }
                    }
                    Ok(())
                })?;
                Ok(json!({ "pool": pool.name, "attached": disk.id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `pool-remove-device`: `{pool, disk}`. Takes a cache disk out of a pool;
/// the disk is empty afterwards.
pub struct PoolRemoveDevice {
    pub state: StateFiles,
}

fn cache_disk(
    pool: &str,
    inventory: &[StorageDisk],
    id: &str,
) -> Result<(String, StorageDisk), Refusal> {
    let disk = inventory
        .iter()
        .find(|d| d.disk.id == id)
        .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
    let (vdevs, _) = vdevs(pool);
    let vdev = vdevs
        .iter()
        .find(|v| v.role == "cache" && v.disks.contains(&disk.by_id))
        .ok_or_else(|| {
            Refusal(
                "request-invalid",
                format!("{} is not a cache disk of {pool}", disk.disk.model),
            )
        })?;
    Ok((vdev.name.clone(), disk.clone()))
}

impl Provider for PoolRemoveDevice {
    fn name(&self) -> &'static str {
        "pool-remove-device"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find_pool(&self.state, param_str(params, "pool")?)?;
        let inventory = inventory::gather(&self.state.durable())?;
        let (vdev, disk) = cache_disk(&pool.name, &inventory, param_str(params, "disk")?)?;
        Ok(json!({
            "pool": pool.name,
            "disk": disk.disk.id,
            "vdev": vdev,
            "removedDisks": [PlannedDisk { id: disk.disk.id.clone(), by_id: disk.by_id.clone(), model: disk.disk.model.clone(), serial: disk.disk.serial.clone(), size_bytes: disk.disk.size_bytes }],
            "cacheSafe": true,
            "commands": [["zpool", "remove", &pool.name, &vdev]],
            "stepIds": ["pool-remove-device"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let pool = find_pool(&state, param_str(&plan, "pool")?)?;
                let inventory = inventory::gather(&state.durable())?;
                let (vdev, disk) = cache_disk(&pool.name, &inventory, param_str(&plan, "disk")?)?;
                if plan["vdev"] != vdev.as_str() {
                    return Err(Refusal("plan-stale", "the cache changed".into()));
                }
                let guid = run(
                    "command-failed",
                    "zpool",
                    &["get", "-H", "-o", "value", "guid", &pool.name],
                )?;
                // Only the cache device leaves; a disk that holds any other
                // part of the pool is not wiped.
                let (departing, survivors) = departing_on(&pool, &disk.by_id, Some("cache"));
                let owner = Owner {
                    departing: &departing,
                    survivors: &survivors,
                    fstype: "zfs_member",
                    id: guid.trim(),
                    mount: None,
                    unlabelled: &departing,
                };
                let scope = scope_of(&disk.by_id, &owner)?;
                progress("pool-remove-device");
                run("command-failed", "zpool", &["remove", &pool.name, &vdev])?;
                wipe_checked(&disk.by_id, &scope, &member_devices(&pool))?;
                state.update_durable(|s| {
                    if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool.name) {
                        p.disks.retain(|d| *d != disk.disk.id);
                    }
                    Ok(())
                })?;
                Ok(json!({ "pool": pool.name, "removed": disk.disk.id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// One block device of a disk, from `lsblk -nrpbo` with [`LSBLK_COLUMNS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub fstype: String,
    pub mount: String,
    /// The GPT partition type, lower case.
    pub parttype: String,
    /// The file system's id: a ZFS pool's GUID, a btrfs UUID.
    pub uuid: String,
    pub partn: Option<u32>,
    pub partuuid: String,
}

const LSBLK_COLUMNS: &str = "NAME,TYPE,SIZE,FSTYPE,MOUNTPOINT,PARTTYPE,UUID,PARTN,PARTUUID";

/// ZFS's partition types on a whole disk it was given: its data partition
/// (number 1) and the reserved one (number 9, 8 MiB).
const ZFS_DATA_TYPE: &str = "6a898cc3-1dd2-11b2-99a6-080020736631";
const ZFS_RESERVED_TYPE: &str = "6a945a3b-1dd2-11b2-99a6-080020736631";
const ZFS_RESERVED_SIZE: u64 = 8 << 20;

fn parse_listing(listing: &str) -> Result<Vec<Listed>, Refusal> {
    let mut out = Vec::new();
    for line in listing.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let field = |i: usize| f.get(i).copied().unwrap_or_default();
        let (name, kind) = (field(0), field(1));
        if !matches!(kind, "disk" | "part") {
            return Err(Refusal("disk-busy", format!("{name} is in use ({kind})")));
        }
        out.push(Listed {
            name: name.to_owned(),
            kind: kind.to_owned(),
            size: field(2).parse().unwrap_or(0),
            fstype: field(3).to_owned(),
            mount: field(4).to_owned(),
            parttype: field(5).to_ascii_lowercase(),
            uuid: field(6).to_owned(),
            partn: field(7).parse().ok(),
            partuuid: field(8).to_ascii_lowercase(),
        });
    }
    Ok(out)
}

/// What is leaving a pool, to recognise its devices: the devices being
/// released (from the kernel's own list, taken before anything is torn
/// down), the pool's other devices, its file system type and id, and the
/// folder it may be mounted at.
pub struct Owner<'a> {
    pub departing: &'a [String],
    pub survivors: &'a [String],
    pub fstype: &'a str,
    pub id: &'a str,
    pub mount: Option<&'a str>,
    /// Cache devices, which may carry no pool id.
    pub unlabelled: &'a [String],
}

/// What wiping a disk may touch, decided before anything is torn down. Every
/// device on the disk must be positively the pool's: one of its members,
/// labelled as its file system with its id (or no id, as cache devices
/// have), or the one ZFS reserved partition beside a whole-disk member
/// (number 9, its type, 8 MiB). Anything else, however small, refuses the
/// wipe; so does any mount but the pool's own folder. Partitions come
/// first, the disk last.
pub fn wipe_scope(listing: &str, owner: &Owner) -> Result<Vec<Listed>, Refusal> {
    let mut listed = parse_listing(listing)?;
    let other = |d: &Listed| {
        Refusal(
            "disk-busy",
            format!(
                "{} holds something that isn't this pool's ({}); nothing was changed",
                d.name,
                if d.fstype.is_empty() {
                    "a partition"
                } else {
                    &d.fstype
                }
            ),
        )
    };
    let member = |d: &Listed| {
        owner.departing.contains(&d.name)
            && d.fstype == owner.fstype
            && (d.uuid == owner.id || (owner.unlabelled.contains(&d.name) && d.uuid.is_empty()))
    };
    let whole_disk_member = owner.fstype == "zfs_member"
        && listed.iter().any(|d| {
            member(d) && d.kind == "part" && d.partn == Some(1) && d.parttype == ZFS_DATA_TYPE
        });
    // A disk that also holds a part of the pool that stays is not wiped.
    if let Some(d) = listed.iter().find(|d| owner.survivors.contains(&d.name)) {
        return Err(Refusal(
            "disk-busy",
            format!("{} is still part of the pool; nothing was changed", d.name),
        ));
    }
    let reserve = |d: &Listed| {
        whole_disk_member
            && d.kind == "part"
            && d.fstype.is_empty()
            && d.partn == Some(9)
            && d.parttype == ZFS_RESERVED_TYPE
            && d.size == ZFS_RESERVED_SIZE
    };
    if !listed.iter().any(member) {
        return Err(Refusal(
            "disk-busy",
            "the pool isn't on this disk any more; nothing was changed".into(),
        ));
    }
    if listed.iter().filter(|d| reserve(d)).count() > 1 {
        return Err(Refusal(
            "disk-busy",
            "more than one ZFS reserved partition; nothing was changed".into(),
        ));
    }
    for d in &listed {
        if !d.mount.is_empty() && !(member(d) && owner.mount == Some(d.mount.as_str())) {
            return Err(Refusal(
                "disk-busy",
                format!("{} is mounted at {}", d.name, d.mount),
            ));
        }
        let known = match d.kind.as_str() {
            "disk" => d.fstype.is_empty() || member(d),
            _ => member(d) || reserve(d),
        };
        if !known {
            return Err(other(d));
        }
    }
    listed.reverse();
    Ok(listed)
}

fn lsblk(by_id: &str) -> Result<String, Refusal> {
    run("command-failed", "lsblk", &["-nrpbo", LSBLK_COLUMNS, by_id])
}

/// [`wipe_scope`] of one disk now.
pub fn scope_of(by_id: &str, owner: &Owner) -> Result<Vec<Listed>, Refusal> {
    super::burnin::guard([("", by_id)])?;
    wipe_scope(&lsblk(by_id)?, owner)
}

/// The identity of a device that must not change between the check and
/// the wipe: its name, kind, size and partition table entry.
fn identity(d: &Listed) -> (&str, &str, u64, Option<u32>, &str, &str) {
    (&d.name, &d.kind, d.size, d.partn, &d.parttype, &d.partuuid)
}

fn same_layout(now: &[Listed], scope: &[Listed]) -> bool {
    now.len() == scope.len()
        && now
            .iter()
            .zip(scope)
            .all(|(a, b)| identity(a) == identity(b))
}

/// Whether a device still shows what the check saw: the same file system
/// and id, or none (the pool cleared its label on leaving). A reserved
/// partition stays empty. Anything else was written since.
fn unchanged_contents(now: &Listed, checked: &Listed) -> bool {
    let reserve = checked.parttype == ZFS_RESERVED_TYPE && checked.fstype.is_empty();
    if reserve {
        return now.fstype.is_empty();
    }
    (now.fstype == checked.fstype && now.uuid == checked.uuid)
        || (now.fstype.is_empty() && now.uuid.is_empty())
}

/// Every reason a checked disk may not be wiped now: its devices or
/// partition entries changed, something was written to them, one is
/// mounted, or one is still part of the pool.
fn wipe_refusal(now: &[Listed], scope: &[Listed], still_members: &[String]) -> Option<String> {
    if !same_layout(now, scope) {
        return Some("its partitions changed since it was checked".into());
    }
    for (d, checked) in now.iter().zip(scope) {
        if !unchanged_contents(d, checked) {
            return Some(format!("{} was written to since it was checked", d.name));
        }
        if !d.mount.is_empty() {
            return Some(format!("{} is mounted", d.name));
        }
        if still_members.contains(&d.name) {
            return Some(format!("{} is still part of the pool", d.name));
        }
    }
    None
}

/// Clears the signatures of a disk whose scope was decided before the pool
/// let go of it, and has the kernel forget its partitions. Each device is
/// opened exclusively first (it fails while anything, ZFS included, still
/// holds it) and held through the wipe; under that hold the disk must show
/// exactly what was checked, nothing written since, none of it still in the
/// pool (`still_members`, read after the release).
pub fn wipe_checked(
    by_id: &str,
    scope: &[Listed],
    still_members: &[String],
) -> Result<(), Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    super::burnin::guard([("", by_id)])?;
    let busy = |why: String| Refusal("disk-busy", format!("{by_id}: {why}; not wiped"));
    let mut held = Vec::new();
    for device in scope {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EXCL)
            .open(&device.name)
            .map_err(|e| busy(format!("{} is in use ({e})", device.name)))?;
        held.push(file);
    }
    let mut now = parse_listing(&lsblk(by_id)?)?;
    now.reverse();
    if let Some(why) = wipe_refusal(&now, scope, still_members) {
        return Err(busy(why));
    }
    for device in &now {
        let name = device.name.trim_start_matches("/dev/");
        let holders = std::fs::read_dir(format!("/sys/class/block/{name}/holders"))
            .map(|d| d.count())
            .map_err(|e| busy(format!("can't tell what holds {} ({e})", device.name)))?;
        if holders > 0 {
            return Err(busy(format!("{} is held by another device", device.name)));
        }
    }
    for device in &now {
        run(
            "command-failed",
            "wipefs",
            &["--all", "--force", &device.name],
        )?;
    }
    // The kernel rereads the table only once nothing has the disk open.
    drop(held);
    for _ in 0..15 {
        if try_run("blockdev", &["--rereadpt", by_id]).is_some()
            || try_run("partx", &["-d", by_id]).is_some()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let _ = try_run("udevadm", &["settle"]);
    Ok(())
}

/// How a pool's devices are recognised, see [`Owner`].
pub fn owner_parts(pool: &ManagedPool, identity: &str) -> (&'static str, String, Option<String>) {
    match pool.kind {
        PoolKind::Btrfs => (
            "btrfs",
            identity.to_owned(),
            Some(format!("{POOL_ROOT}/{}", pool.name)),
        ),
        _ => ("zfs_member", identity.to_owned(), None),
    }
}

/// `(role, path)` of every device in `zpool status -P` output: `data`, or
/// the section it is listed under (`cache`, `logs`, `spares`, `special`,
/// `dedup`).
pub fn member_roles(status: &str) -> Vec<(String, String)> {
    let mut role = "data".to_owned();
    let mut in_config = false;
    let mut out = Vec::new();
    for line in status.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("config:") {
            in_config = true;
            continue;
        }
        if trimmed.starts_with("errors:") {
            in_config = false;
        }
        if !in_config {
            continue;
        }
        let token = trimmed.split_whitespace().next().unwrap_or_default();
        if ["cache", "logs", "spares", "special", "dedup"].contains(&token) {
            role = token.to_owned();
        } else if token.starts_with('/') {
            out.push((role.clone(), token.to_owned()));
        }
    }
    out
}

/// A ZFS pool's devices on one disk (of `role`, when given) as kernel
/// paths, and all its other devices: what leaves and what stays.
pub fn departing_on(
    pool: &ManagedPool,
    by_id: &str,
    role: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let disk = kernel_disk(by_id);
    let mut departing = Vec::new();
    let mut survivors = Vec::new();
    let status = try_run("zpool", &["status", "-P", &pool.name]).unwrap_or_default();
    for (r, path) in member_roles(&status) {
        let Ok(real) = std::fs::canonicalize(&path) else {
            continue;
        };
        let real = real.to_string_lossy().into_owned();
        if disk.is_some() && kernel_disk(&real) == disk && role.is_none_or(|want| want == r) {
            departing.push(real);
        } else {
            survivors.push(real);
        }
    }
    (departing, survivors)
}

/// A ZFS pool's cache devices, as kernel paths.
fn cache_devices(pool: &ManagedPool) -> Vec<String> {
    if pool.kind != PoolKind::Zfs {
        return Vec::new();
    }
    member_roles(&try_run("zpool", &["status", "-P", &pool.name]).unwrap_or_default())
        .into_iter()
        .filter(|(role, _)| role == "cache")
        .filter_map(|(_, p)| std::fs::canonicalize(p).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// The devices a pool is on now, as kernel paths (`/dev/sdb1`): the exact
/// partitions or disks, not the disks around them.
pub fn member_devices(pool: &ManagedPool) -> Vec<String> {
    let paths: Vec<String> = match pool.kind {
        PoolKind::Zfs => {
            member_roles(&try_run("zpool", &["status", "-P", &pool.name]).unwrap_or_default())
                .into_iter()
                .map(|(_, path)| path)
                .collect()
        }
        PoolKind::Btrfs => try_run("btrfs", &["filesystem", "show", &pool.uuid])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split(" path ").nth(1))
            .map(|p| p.trim().to_owned())
            .collect(),
        PoolKind::Array => Vec::new(),
    };
    paths
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// The whole disk a member path is on, as a kernel name (`sdb`).
fn kernel_disk(path: &str) -> Option<String> {
    let real = std::fs::canonicalize(path).ok()?;
    let name = real.file_name()?.to_string_lossy().into_owned();
    let parent = try_run("lsblk", &["-ndo", "PKNAME", real.to_str()?])
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty());
    Some(parent.unwrap_or(name))
}

/// A pool's identity (ZFS GUID, btrfs UUID) and the disks it is on now,
/// from the pool itself rather than saved state.
pub fn live_pool(
    state: &StateFiles,
    pool: &ManagedPool,
) -> Result<(String, Vec<PlannedDisk>), Refusal> {
    let gone = |why: &str| Refusal("pool-not-found", format!("{}: {why}", pool.name));
    let (identity, paths): (String, Vec<String>) = match pool.kind {
        PoolKind::Zfs => {
            let guid = try_run("zpool", &["get", "-H", "-o", "value", "guid", &pool.name])
                .map(|g| g.trim().to_owned())
                .ok_or_else(|| gone("not imported"))?;
            let (vdevs, _) = vdevs(&pool.name);
            (guid, vdevs.into_iter().flat_map(|v| v.disks).collect())
        }
        PoolKind::Btrfs => {
            let shown = try_run("btrfs", &["filesystem", "show", &pool.uuid])
                .ok_or_else(|| gone("not found"))?;
            let paths = shown
                .lines()
                .filter_map(|l| l.split(" path ").nth(1))
                .map(|p| p.trim().to_owned())
                .collect();
            (pool.uuid.clone(), paths)
        }
        PoolKind::Array => return Err(Refusal("pool-unsupported", pool.name.clone())),
    };
    let inventory = inventory::gather(&state.durable())?;
    let mut members: Vec<PlannedDisk> = Vec::new();
    for path in paths {
        let name = kernel_disk(&path).ok_or_else(|| gone(&format!("{path} can't be found")))?;
        let found: Vec<&StorageDisk> = inventory.iter().filter(|d| d.disk.name == name).collect();
        let [disk] = found[..] else {
            return Err(gone(&format!("{path} is not one known disk")));
        };
        if disk.by_id.is_empty() {
            return Err(Refusal(
                "disk-no-identity",
                format!("{name} has no stable identity"),
            ));
        }
        if !members.iter().any(|m| m.id == disk.disk.id) {
            members.push(PlannedDisk::of(disk));
        }
    }
    if identity.is_empty() || members.is_empty() {
        return Err(gone("no members"));
    }
    members.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((identity, members))
}

/// The kernel names of a pool's member disks, from the kernel's own view
/// (no disk is read).
fn live_names(pool: &ManagedPool) -> Vec<String> {
    match pool.kind {
        PoolKind::Zfs => vdevs(&pool.name)
            .0
            .into_iter()
            .flat_map(|v| v.disks)
            .filter_map(|p| kernel_disk(&p))
            .collect(),
        PoolKind::Btrfs => std::fs::read_dir(format!("/sys/fs/btrfs/{}/devices", pool.uuid))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| kernel_disk(&format!("/dev/{}", e.file_name().to_string_lossy())))
            .collect(),
        PoolKind::Array => Vec::new(),
    }
}

/// Adds disks a pool is on but the saved state misses (an expansion
/// interrupted between its steps). Never removes any.
pub fn reconcile_members(state: &StateFiles) {
    let durable = state.durable();
    let disks = inventory::passive();
    let mut found: Vec<(String, String)> = Vec::new();
    for pool in &durable.pools {
        for name in live_names(pool) {
            if let Some(d) = disks.iter().find(|d| d.name == name)
                && !pool.disks.contains(&d.id)
            {
                found.push((pool.name.clone(), d.id.clone()));
            }
        }
    }
    if found.is_empty() {
        return;
    }
    tracing::warn!(?found, "recording pool members the saved state missed");
    let _ = state.update_durable(|s| {
        for (pool, id) in &found {
            if let Some(p) = s.pools.iter_mut().find(|p| &p.name == pool)
                && !p.disks.contains(id)
            {
                p.disks.push(id.clone());
            }
        }
        Ok(())
    });
}

/// Whether the reviewed pool is the same pool on the same disks now.
pub fn check_review(
    planned_identity: &str,
    planned: &[PlannedDisk],
    identity: &str,
    live: &[PlannedDisk],
) -> Result<(), Refusal> {
    let key = |d: &PlannedDisk| {
        (
            d.id.clone(),
            d.by_id.clone(),
            d.serial.clone(),
            d.size_bytes,
        )
    };
    let mut a: Vec<_> = planned.iter().map(key).collect();
    let mut b: Vec<_> = live.iter().map(key).collect();
    a.sort();
    b.sort();
    if planned_identity != identity || a != b {
        return Err(Refusal(
            "plan-stale",
            "the pool or its disks changed since the review; review the deletion again".into(),
        ));
    }
    Ok(())
}

/// What deleting a pool takes with it.
struct Dependents {
    shares: Vec<String>,
    apps: Vec<(String, String)>,
    backups: Option<String>,
    datasets: Vec<String>,
    snapshots: usize,
    /// Docker keeps every app's images here.
    docker: bool,
    /// Apps on other pools that need Docker's files on this one.
    docker_users: Vec<String>,
}

fn dependents(state: &StateFiles, apps: &Apps, pool: &ManagedPool) -> Dependents {
    let durable = state.durable();
    let prefix = format!("{}/", pool.name);
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let inside = |p: &str| p == path || p.starts_with(&format!("{path}/"));
    let docker_here = Apps::docker_root().is_some_and(|r| inside(&r));
    let docker_users: Vec<String> = if docker_here {
        apps.installed()
            .into_iter()
            .filter(|(i, _)| i.pool != pool.name && !i.storage.values().any(|p| inside(p)))
            .map(|(i, _)| i.name)
            .collect()
    } else {
        Vec::new()
    };
    let snapshots = match pool.kind {
        PoolKind::Zfs => try_run(
            "zfs",
            &[
                "list", "-H", "-t", "snapshot", "-r", "-o", "name", &pool.name,
            ],
        )
        .map_or(0, |o| o.lines().count()),
        _ => std::fs::read_dir(format!("{path}/.snapshots")).map_or(0, |d| d.flatten().count()),
    };
    Dependents {
        shares: durable
            .shares
            .iter()
            .filter(|s| s.source.starts_with(&prefix) || inside(&s.path))
            .map(|s| s.name.clone())
            .collect(),
        apps: apps
            .installed()
            .into_iter()
            .filter(|(i, _)| i.pool == pool.name || i.storage.values().any(|p| inside(p)))
            .map(|(i, _)| (i.id, i.name))
            .collect(),
        backups: durable.backups.clone().filter(|b| b.starts_with(&prefix)),
        datasets: super::pools::list(&durable)
            .into_iter()
            .find(|p| p.name == pool.name)
            .map(|p| p.datasets.into_iter().map(|d| d.name).collect())
            .unwrap_or_default(),
        snapshots,
        docker: docker_here,
        docker_users,
    }
}

/// `pool-destroy`: `{name, confirm}`. `confirm` must repeat the name. Stops
/// and removes what depends on the pool (its shares, the apps that use it,
/// the backups kept there), destroys the pool and leaves its disks empty.
pub struct PoolDestroy {
    pub state: StateFiles,
    pub apps: Apps,
}

impl Provider for PoolDestroy {
    fn name(&self) -> &'static str {
        "pool-destroy"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        if param_str(params, "confirm")? != name {
            return Err(Refusal(
                "request-invalid",
                "type the pool's name to delete it".into(),
            ));
        }
        let pool = find_pool(&self.state, name)?;
        if pool.kind == PoolKind::Array {
            return Err(Refusal(
                "pool-unsupported",
                "an adopted array keeps its files on its disks; it is not deleted here".into(),
            ));
        }
        let deps = dependents(&self.state, &self.apps, &pool);
        if !deps.docker_users.is_empty() {
            return Err(Refusal(
                "pool-in-use",
                format!(
                    "Docker keeps the files of every app on this pool, including {}; remove those apps first",
                    deps.docker_users.join(", ")
                ),
            ));
        }
        let (identity, disks) = live_pool(&self.state, &pool)?;
        let members = member_devices(&pool);
        let caches = cache_devices(&pool);
        let (fstype, id, mount) = owner_parts(&pool, &identity);
        let owner = Owner {
            departing: &members,
            survivors: &[],
            fstype,
            id: &id,
            mount: mount.as_deref(),
            unlabelled: &caches,
        };
        for disk in &disks {
            scope_of(&disk.by_id, &owner)?;
        }
        Ok(json!({
            "name": name,
            "confirm": name,
            "identity": identity,
            "kind": pool.kind,
            "destroys": true,
            "dependents": {
                "shares": deps.shares,
                "apps": deps.apps.iter().map(|(id, n)| json!({ "id": id, "name": n })).collect::<Vec<_>>(),
                "backups": deps.backups,
                "datasets": deps.datasets,
                "snapshots": deps.snapshots,
            },
            "disks": disks,
            "stepIds": ["pool-stop-apps", "pool-remove-shares", "pool-destroy", "pool-wipe"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        let apps = self.apps.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || destroy(&state, &apps, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn destroy(
    state: &StateFiles,
    apps: &Apps,
    plan: &Value,
    progress: &ProgressFn,
) -> Result<Value, Refusal> {
    let name = param_str(plan, "name")?.to_owned();
    if param_str(plan, "confirm")? != name {
        return Err(Refusal("plan-invalid", "unconfirmed".into()));
    }
    let pool = find_pool(state, &name)?;
    if pool.kind == PoolKind::Array {
        return Err(Refusal("pool-unsupported", name));
    }
    let deps = dependents(state, apps, &pool);
    let planned = &plan["dependents"];
    let list = |key: &str| {
        let mut v = serde_json::from_value::<Vec<String>>(planned[key].clone()).unwrap_or_default();
        v.sort();
        v
    };
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let app_ids: Vec<String> = deps.apps.iter().map(|(id, _)| id.clone()).collect();
    let mut planned_apps: Vec<String> = planned["apps"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    planned_apps.sort();
    if list("shares") != sorted(deps.shares.clone())
        || planned_apps != sorted(app_ids.clone())
        || list("datasets") != sorted(deps.datasets.clone())
        || planned["backups"].as_str() != deps.backups.as_deref()
        || !deps.docker_users.is_empty()
    {
        return Err(Refusal(
            "plan-stale",
            "what uses the pool changed since the review".into(),
        ));
    }
    let disks: Vec<PlannedDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let (identity, live) = live_pool(state, &pool)?;
    check_review(
        plan["identity"].as_str().unwrap_or_default(),
        &disks,
        &identity,
        &live,
    )?;
    // What each disk's wipe may touch is settled now, while the pool still
    // shows which partitions are its own.
    let members = member_devices(&pool);
    let caches = cache_devices(&pool);
    let (fstype, id, mount) = owner_parts(&pool, &identity);
    let owner = Owner {
        departing: &members,
        survivors: &[],
        fstype,
        id: &id,
        mount: mount.as_deref(),
        unlabelled: &caches,
    };
    let scopes = disks
        .iter()
        .map(|d| scope_of(&d.by_id, &owner))
        .collect::<Result<Vec<_>, _>>()?;
    // Stop first and keep everything recorded: if the pool can't be
    // destroyed, the shares and apps come back as they were.
    progress("pool-stop-apps");
    for id in &app_ids {
        apps.stop_app(id);
    }
    progress("pool-remove-shares");
    let prefix = format!("{name}/");
    let saved_shares = state.durable().shares;
    state.update_durable(|s| {
        s.shares.retain(|x| !deps.shares.contains(&x.name));
        Ok(())
    })?;
    super::shares::apply(state)?;
    let undo = |why: Refusal| {
        let _ = state.update_durable(|s| {
            s.shares = saved_shares.clone();
            Ok(())
        });
        let _ = super::shares::apply(state);
        if deps.docker {
            let _ = try_run("systemctl", &["start", "docker.service"]);
        }
        for id in &app_ids {
            apps.start(id);
        }
        why
    };
    // Docker holds its files open; with them on this pool it stops first.
    if deps.docker {
        let _ = try_run("systemctl", &["stop", "docker.service", "docker.socket"]);
    }
    if deps.backups.is_some() {
        // The device backups' bind mount (btrfs) goes before the pool.
        let _ = try_run("systemctl", &["disable", "--now", "srv-backups.mount"]);
        let _ = std::fs::remove_file("/etc/systemd/system/srv-backups.mount");
        let _ = try_run("systemctl", &["daemon-reload"]);
    }
    progress("pool-destroy");
    let path = format!("{POOL_ROOT}/{name}");
    match pool.kind {
        PoolKind::Zfs => {
            run("destroy-failed", "zpool", &["destroy", "-f", &name]).map_err(undo)?;
        }
        PoolKind::Btrfs => {
            let unit = run(
                "command-failed",
                "systemd-escape",
                &["--path", "--suffix=mount", &path],
            )?
            .trim()
            .to_owned();
            let _ = try_run("systemctl", &["disable", "--now", &unit]);
            let _ = std::fs::remove_file(format!("/etc/systemd/system/{unit}"));
            let _ = try_run("systemctl", &["daemon-reload"]);
            if try_run("findmnt", &["-n", &path]).is_some() {
                run("destroy-failed", "umount", &[&path]).map_err(undo)?;
            }
        }
        PoolKind::Array => {}
    }
    // The pool is gone: its apps, backups setting and Docker's storage go
    // with it.
    for id in &app_ids {
        if deps.docker || crate::apps::uninstall(apps, id).is_err() {
            apps.forget_app(id);
        }
    }
    if deps.docker {
        Apps::forget_docker_root();
    }
    state.update_durable(|s| {
        if s.backups.as_ref().is_some_and(|b| b.starts_with(&prefix)) {
            s.backups = None;
        }
        Ok(())
    })?;
    // The pool is gone from the system, so it goes from the saved state
    // before any wipe: a disk that can't be wiped must not leave a pool
    // behind that no longer exists.
    let _ = std::fs::remove_dir(&path);
    state.update_durable(|s| {
        s.pools.retain(|p| p.name != name);
        s.snapshot_policies
            .retain(|k, _| k != &name && !k.starts_with(&prefix));
        s.checks.retain(|k, _| !k.starts_with(&prefix));
        Ok(())
    })?;
    progress("pool-wipe");
    // Only the disks the review named and the pool was on, each checked
    // again: the same disk, holding nothing but what this pool left.
    let now = inventory::gather(&state.durable())?;
    for (disk, scope) in disks.iter().zip(&scopes) {
        let found = now
            .iter()
            .find(|d| d.disk.id == disk.id && d.by_id == disk.by_id && d.disk.serial == disk.serial)
            .ok_or_else(|| Refusal("disk-not-found", format!("{} is gone", disk.by_id)))?;
        let fs_uuid = try_run("blkid", &["-o", "value", "-s", "UUID", &disk.by_id]);
        if !left_by_pool(
            &found.role,
            pool.kind,
            &identity,
            fs_uuid.as_deref().map(str::trim),
        ) {
            return Err(Refusal(
                "disk-busy",
                format!("{} belongs to something else now; not wiped", disk.by_id),
            ));
        }
        wipe_checked(&disk.by_id, scope, &member_devices(&pool))?;
    }
    Ok(json!({ "destroyed": name, "disks": disks.len() }))
}

/// Whether a disk a deleted pool was on holds nothing but what that pool
/// left: no signature, or the pool's own ZFS label or btrfs file system.
pub fn left_by_pool(
    role: &DiskRole,
    kind: PoolKind,
    identity: &str,
    fs_uuid: Option<&str>,
) -> bool {
    match role {
        DiskRole::Empty => true,
        DiskRole::ZfsMember { guid, .. } => {
            kind == PoolKind::Zfs && !identity.is_empty() && guid == identity
        }
        DiskRole::Pool { .. } | DiskRole::System => false,
        _ => kind == PoolKind::Btrfs && !identity.is_empty() && fs_uuid == Some(identity),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "  pool: tank
 state: ONLINE
expand: expansion of raidz1-0 in progress since Thu Dec 17 10:00:00 2026
\t1.2G / 4.8G copied at 40M/s, 25.00% done, 00:01:30 to go
config:

\tNAME                                  STATE     READ WRITE CKSUM
\ttank                                  ONLINE       0     0     0
\t  raidz1-0                            ONLINE       0     0     0
\t    /dev/disk/by-id/ata-A-part1       ONLINE       0     0     0
\t    /dev/disk/by-id/ata-B-part1       ONLINE       0     0     0
\t    /dev/disk/by-id/ata-C-part1       ONLINE       0     0     0
\tspecial
\t  mirror-1                            ONLINE       0     0     0
\t    /dev/disk/by-id/nvme-S1-part1     ONLINE       0     0     0
\t    /dev/disk/by-id/nvme-S2-part1     ONLINE       0     0     0
\tcache
\t  /dev/disk/by-id/nvme-C1-part1       ONLINE       0     0     0

errors: No known data errors
";

    #[test]
    fn the_status_names_every_vdev_by_role() {
        let (vdevs, activity) = parse_status(STATUS, "tank");
        assert_eq!(vdevs.len(), 3);
        assert_eq!(
            (vdevs[0].role.as_str(), vdevs[0].kind.as_str()),
            ("data", "raidz1")
        );
        assert_eq!(
            vdevs[0].disks,
            [
                "/dev/disk/by-id/ata-A",
                "/dev/disk/by-id/ata-B",
                "/dev/disk/by-id/ata-C"
            ]
        );
        assert_eq!(
            (vdevs[1].role.as_str(), vdevs[1].kind.as_str()),
            ("special", "mirror")
        );
        assert_eq!(vdevs[2].role, "cache");
        assert_eq!(
            (vdevs[2].kind.as_str(), vdevs[2].disks.as_slice()),
            ("disk", &["/dev/disk/by-id/nvme-C1".to_owned()][..])
        );
        assert!(activity.unwrap().starts_with("expansion of raidz1-0"));
    }

    #[test]
    fn a_lone_disk_pool_has_one_disk_vdev() {
        let status = "config:\n\n\tNAME STATE\n\tfast ONLINE\n\t  /dev/disk/by-id/nvme-X ONLINE\n\nerrors: none\n";
        let (vdevs, activity) = parse_status(status, "fast");
        assert_eq!(vdevs.len(), 1);
        assert_eq!(
            (vdevs[0].kind.as_str(), vdevs[0].disks[0].as_str()),
            ("disk", "/dev/disk/by-id/nvme-X")
        );
        assert!(activity.is_none());
    }

    fn pool(layout: PoolLayout) -> ManagedPool {
        ManagedPool {
            name: "tank".into(),
            kind: PoolKind::Zfs,
            layout,
            disks: vec![],
            uuid: String::new(),
            datasets: vec![],
            array: None,
        }
    }

    fn disk(n: u8) -> PlannedDisk {
        PlannedDisk {
            id: format!("d{n}"),
            by_id: format!("/dev/disk/by-id/ata-{n}"),
            model: "M".into(),
            serial: format!("S{n}"),
            size_bytes: 1 << 40,
        }
    }

    #[test]
    fn added_vdevs_match_the_pool_and_specials_are_mirrors() {
        let c = add_commands(&pool(PoolLayout::Raidz1), "cache", &[disk(1)]).unwrap();
        assert_eq!(
            c[0].join(" "),
            "zpool add -o ashift=12 tank cache /dev/disk/by-id/ata-1"
        );
        let c = add_commands(&pool(PoolLayout::Raidz1), "special", &[disk(1), disk(2)]).unwrap();
        assert_eq!(
            c[0].join(" "),
            "zpool add -o ashift=12 tank special mirror /dev/disk/by-id/ata-1 /dev/disk/by-id/ata-2"
        );
        assert_eq!(c[1].join(" "), "zfs set special_small_blocks=64K tank");
        assert!(add_commands(&pool(PoolLayout::Raidz1), "special", &[disk(1)]).is_err());
        let c = add_commands(&pool(PoolLayout::Mirror), "data", &[disk(1), disk(2)]).unwrap();
        assert_eq!(
            c[0].join(" "),
            "zpool add -o ashift=12 tank mirror /dev/disk/by-id/ata-1 /dev/disk/by-id/ata-2"
        );
        assert_eq!(c[1].join(" "), "zpool set autoexpand=on tank");
        assert!(add_commands(&pool(PoolLayout::Mirror), "data", &[disk(1)]).is_err());
        assert!(
            add_commands(
                &pool(PoolLayout::Raidz2),
                "data",
                &[disk(1), disk(2), disk(3)]
            )
            .is_err()
        );
        assert!(add_commands(&pool(PoolLayout::Mirror), "log", &[disk(1)]).is_err());
    }

    fn member(id: &str, serial: &str) -> PlannedDisk {
        PlannedDisk {
            id: id.into(),
            by_id: format!("/dev/disk/by-id/ata-{serial}"),
            model: "M".into(),
            serial: serial.into(),
            size_bytes: 1 << 40,
        }
    }

    #[test]
    fn a_deleted_pool_s_disks_may_carry_only_its_own_label() {
        let member = |guid: &str| DiskRole::ZfsMember {
            pool: "old".into(),
            guid: guid.into(),
            last_host: "tower".into(),
        };
        // ZFS keeps the destroyed pool's label on its disks.
        assert!(left_by_pool(&member("42"), PoolKind::Zfs, "42", None));
        assert!(!left_by_pool(&member("7"), PoolKind::Zfs, "42", None));
        assert!(left_by_pool(&DiskRole::Empty, PoolKind::Zfs, "42", None));
        assert!(!left_by_pool(
            &DiskRole::Pool {
                pool: "fast".into()
            },
            PoolKind::Zfs,
            "42",
            None
        ));
        assert!(!left_by_pool(
            &DiskRole::System,
            PoolKind::Btrfs,
            "u",
            Some("u")
        ));
        let plain = DiskRole::Unknown {
            reason: "btrfs".into(),
        };
        assert!(left_by_pool(&plain, PoolKind::Btrfs, "u-1", Some("u-1")));
        assert!(!left_by_pool(&plain, PoolKind::Btrfs, "u-1", Some("u-2")));
        assert!(!left_by_pool(&plain, PoolKind::Zfs, "u-1", Some("u-1")));
    }

    #[test]
    fn a_stale_deletion_review_is_refused() {
        let reviewed = [
            member("wwn-a", "A"),
            member("wwn-b", "B"),
            member("wwn-c", "C"),
        ];
        // The same pool on the same disks, in another order: fine.
        let now = [
            member("wwn-c", "C"),
            member("wwn-a", "A"),
            member("wwn-b", "B"),
        ];
        assert!(check_review("123", &reviewed, "123", &now).is_ok());
        // The cache disk went elsewhere after the review: its slot is now
        // another disk's, which must not be wiped.
        let moved = [member("wwn-a", "A"), member("wwn-b", "B")];
        assert_eq!(
            check_review("123", &reviewed, "123", &moved).unwrap_err().0,
            "plan-stale"
        );
        // Another pool with the same name.
        assert_eq!(
            check_review("123", &reviewed, "999", &now).unwrap_err().0,
            "plan-stale"
        );
        // A swapped disk behind the same id path.
        let swapped = [
            member("wwn-a", "A"),
            member("wwn-b", "B"),
            member("wwn-c", "X"),
        ];
        assert!(check_review("123", &reviewed, "123", &swapped).is_err());
    }

    /// One `lsblk` line: name, kind, size, file system, mount, partition
    /// type, file system id, partition number, partition id.
    #[allow(clippy::too_many_arguments)]
    fn dev(
        name: &str,
        kind: &str,
        size: u64,
        fs: &str,
        mount: &str,
        ptype: &str,
        uuid: &str,
        n: &str,
        puuid: &str,
    ) -> String {
        format!("{name} {kind} {size} {fs} {mount} {ptype} {uuid} {n} {puuid}\n")
    }

    #[test]
    fn only_the_departing_device_is_wiped() {
        let status = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME STATE\n\ttank ONLINE\n\t  /dev/disk/by-id/ata-A-part1 ONLINE\n\tcache\n\t  /dev/disk/by-id/ata-A-part2 ONLINE\n\nerrors: No known data errors\n";
        assert_eq!(
            member_roles(status),
            [
                ("data".to_owned(), "/dev/disk/by-id/ata-A-part1".to_owned()),
                ("cache".to_owned(), "/dev/disk/by-id/ata-A-part2".to_owned())
            ]
        );
        // A data partition and a cache partition of one pool on one disk:
        // removing the cache leaves the data, so the disk isn't wiped.
        let cache = vec!["/dev/sdb2".to_owned()];
        let staying = vec!["/dev/sdb1".to_owned()];
        let owner = Owner {
            departing: &cache,
            survivors: &staying,
            fstype: "zfs_member",
            id: "42",
            mount: None,
            unlabelled: &cache,
        };
        let pair = format!(
            "{}{}{}",
            dev("/dev/sdb", "disk", 1 << 40, "", "", "", "", "", ""),
            dev(
                "/dev/sdb1",
                "part",
                1 << 39,
                "zfs_member",
                "",
                ZFS_DATA_TYPE,
                "42",
                "1",
                "p1"
            ),
            dev(
                "/dev/sdb2",
                "part",
                1 << 39,
                "zfs_member",
                "",
                ZFS_DATA_TYPE,
                "",
                "2",
                "p2"
            ),
        );
        let refused = wipe_scope(&pair, &owner).unwrap_err();
        assert!(
            refused.1.contains("/dev/sdb1") && refused.1.contains("still part of the pool"),
            "{}",
            refused.1
        );
        // Without a pool id only a cache device counts as the pool's.
        let alone = format!(
            "{}{}",
            dev("/dev/sdc", "disk", 1 << 40, "", "", "", "", "", ""),
            dev(
                "/dev/sdc1",
                "part",
                1 << 40,
                "zfs_member",
                "",
                ZFS_DATA_TYPE,
                "",
                "1",
                "p1"
            ),
        );
        let c = vec!["/dev/sdc1".to_owned()];
        let as_cache = Owner {
            departing: &c,
            survivors: &[],
            unlabelled: &c,
            ..owner
        };
        assert!(wipe_scope(&alone, &as_cache).is_ok());
        assert!(
            wipe_scope(
                &alone,
                &Owner {
                    unlabelled: &[],
                    ..as_cache
                }
            )
            .is_err()
        );
        // The reserve is ZFS's only.
        let reserve = dev(
            "/dev/sdc9",
            "part",
            ZFS_RESERVED_SIZE,
            "",
            "",
            ZFS_RESERVED_TYPE,
            "",
            "9",
            "p9",
        );
        let btrfs_with_reserve = format!(
            "{}{}{reserve}",
            dev("/dev/sdc", "disk", 1 << 40, "", "", "", "", "", ""),
            dev(
                "/dev/sdc1",
                "part",
                1 << 40,
                "btrfs",
                "",
                ZFS_DATA_TYPE,
                "u",
                "1",
                "p1"
            ),
        );
        assert!(
            wipe_scope(
                &btrfs_with_reserve,
                &Owner {
                    fstype: "btrfs",
                    id: "u",
                    unlabelled: &[],
                    ..as_cache
                }
            )
            .is_err()
        );
    }

    #[test]
    fn nothing_written_since_the_check_is_wiped() {
        let line = |fs: &str, uuid: &str, ptype: &str, n: &str| {
            dev("/dev/sdb1", "part", 8, fs, "", ptype, uuid, n, "p1")
        };
        let checked = parse_listing(&line("zfs_member", "42", ZFS_DATA_TYPE, "1")).unwrap();
        // ZFS cleared its label on leaving: fine.
        let cleared = parse_listing(&line("", "", ZFS_DATA_TYPE, "1")).unwrap();
        assert_eq!(wipe_refusal(&cleared, &checked, &[]), None);
        // Formatted since, in the same partition table entry: refused.
        let formatted = parse_listing(&line("ext4", "new-uuid", ZFS_DATA_TYPE, "1")).unwrap();
        assert!(wipe_refusal(&formatted, &checked, &[]).is_some());
        let relabelled = parse_listing(&line("zfs_member", "7", ZFS_DATA_TYPE, "1")).unwrap();
        assert!(wipe_refusal(&relabelled, &checked, &[]).is_some());
        // Still in the pool after the release: refused.
        assert!(wipe_refusal(&checked, &checked, &["/dev/sdb1".to_owned()]).is_some());
        // A reserve that gained contents: refused.
        let reserve = |fs: &str| {
            dev(
                "/dev/sdb9",
                "part",
                ZFS_RESERVED_SIZE,
                fs,
                "",
                ZFS_RESERVED_TYPE,
                "",
                "9",
                "p9",
            )
        };
        let r_checked = parse_listing(&reserve("")).unwrap();
        let r_written = parse_listing(&reserve("vfat")).unwrap();
        assert!(wipe_refusal(&r_written, &r_checked, &[]).is_some());
        assert_eq!(wipe_refusal(&r_checked, &r_checked, &[]), None);
    }

    #[test]
    fn the_wipe_finds_the_table_it_checked() {
        let checked = parse_listing(&dev(
            "/dev/sdb1",
            "part",
            8,
            "zfs_member",
            "",
            ZFS_DATA_TYPE,
            "42",
            "1",
            "p1",
        ))
        .unwrap();
        // Labels can go with the pool; the partition entry must stay.
        let unlabelled = parse_listing(&dev(
            "/dev/sdb1",
            "part",
            8,
            "",
            "",
            ZFS_DATA_TYPE,
            "",
            "1",
            "p1",
        ))
        .unwrap();
        assert!(same_layout(&unlabelled, &checked));
        let replaced = parse_listing(&dev(
            "/dev/sdb1",
            "part",
            8,
            "",
            "",
            ZFS_DATA_TYPE,
            "",
            "1",
            "other",
        ))
        .unwrap();
        assert!(!same_layout(&replaced, &checked));
        let retyped = parse_listing(&dev(
            "/dev/sdb1",
            "part",
            8,
            "",
            "",
            ZFS_RESERVED_TYPE,
            "",
            "1",
            "p1",
        ))
        .unwrap();
        assert!(!same_layout(&retyped, &checked));
    }

    #[test]
    fn a_wipe_touches_only_what_the_pool_is_on() {
        const LINUX: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";
        let members = vec!["/dev/sdb1".to_owned()];
        let zfs = Owner {
            departing: &members,
            survivors: &[],
            fstype: "zfs_member",
            id: "42",
            mount: None,
            unlabelled: &[],
        };
        let disk = dev(
            "/dev/sdb",
            "disk",
            4_000_787_030_016,
            "",
            "",
            "",
            "",
            "",
            "",
        );
        let data = dev(
            "/dev/sdb1",
            "part",
            4_000_776_716_288,
            "zfs_member",
            "",
            ZFS_DATA_TYPE,
            "42",
            "1",
            "p1",
        );
        let reserve = dev(
            "/dev/sdb9",
            "part",
            ZFS_RESERVED_SIZE,
            "",
            "",
            ZFS_RESERVED_TYPE,
            "",
            "9",
            "p9",
        );
        // A whole-disk member: its data partition and the reserved one.
        let whole = format!("{disk}{data}{reserve}");
        let names: Vec<String> = wipe_scope(&whole, &zfs)
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["/dev/sdb9", "/dev/sdb1", "/dev/sdb"]);
        // A small raw partition of someone else's beside it, with or without
        // the real reserve: refused before anything is torn down.
        let raw = dev(
            "/dev/sdb2",
            "part",
            ZFS_RESERVED_SIZE,
            "",
            "",
            LINUX,
            "",
            "2",
            "p2",
        );
        assert!(wipe_scope(&format!("{disk}{data}{raw}"), &zfs).is_err());
        assert!(wipe_scope(&format!("{disk}{data}{raw}{reserve}"), &zfs).is_err());
        // A partition dressed as the reserve but numbered otherwise, or the
        // reserve beside a member that isn't a whole-disk data partition.
        let fake = dev(
            "/dev/sdb3",
            "part",
            ZFS_RESERVED_SIZE,
            "",
            "",
            ZFS_RESERVED_TYPE,
            "",
            "3",
            "p3",
        );
        assert!(wipe_scope(&format!("{disk}{data}{reserve}{fake}"), &zfs).is_err());
        let plain_member = dev(
            "/dev/sdb1",
            "part",
            1 << 40,
            "zfs_member",
            "",
            LINUX,
            "42",
            "1",
            "p1",
        );
        assert!(wipe_scope(&format!("{disk}{plain_member}{reserve}"), &zfs).is_err());
        // Another pool's label on the member's name, and other file systems.
        let foreign = dev(
            "/dev/sdb1",
            "part",
            1 << 40,
            "zfs_member",
            "",
            ZFS_DATA_TYPE,
            "7",
            "1",
            "p1",
        );
        assert!(wipe_scope(&format!("{disk}{foreign}"), &zfs).is_err());
        let ext4 = dev(
            "/dev/sdb2",
            "part",
            1 << 40,
            "ext4",
            "",
            LINUX,
            "u",
            "2",
            "p2",
        );
        let refused = wipe_scope(&format!("{disk}{data}{ext4}"), &zfs).unwrap_err();
        assert!(refused.1.contains("/dev/sdb2"));
        // A disk the pool isn't on, and a mapping.
        let elsewhere = vec!["/dev/sdc1".to_owned()];
        assert!(
            wipe_scope(
                &whole,
                &Owner {
                    departing: &elsewhere,
                    ..zfs
                }
            )
            .is_err()
        );
        assert!(
            wipe_scope(
                &format!("{disk}/dev/mapper/secret crypt 1 ext4      \n"),
                &zfs
            )
            .is_err()
        );
        // A btrfs pool may be mounted at its own folder, nowhere else.
        let devices = vec!["/dev/sdc".to_owned()];
        let btrfs = Owner {
            departing: &devices,
            survivors: &[],
            fstype: "btrfs",
            id: "u-1",
            mount: Some("/srv/pools/fast"),
            unlabelled: &[],
        };
        assert!(
            wipe_scope(
                &dev(
                    "/dev/sdc",
                    "disk",
                    1 << 40,
                    "btrfs",
                    "/srv/pools/fast",
                    "",
                    "u-1",
                    "",
                    ""
                ),
                &btrfs
            )
            .is_ok()
        );
        assert!(
            wipe_scope(
                &dev(
                    "/dev/sdc",
                    "disk",
                    1 << 40,
                    "btrfs",
                    "/srv/data",
                    "",
                    "u-1",
                    "",
                    ""
                ),
                &btrfs
            )
            .is_err()
        );
        assert!(
            wipe_scope(
                &dev("/dev/sdc", "disk", 1 << 40, "btrfs", "", "", "u-2", "", ""),
                &btrfs
            )
            .is_err()
        );
    }
}
