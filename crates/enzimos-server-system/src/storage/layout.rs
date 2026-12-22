//! Changing how a pool is built: a read cache, a special vdev, more disks,
//! RAIDZ expansion, and deleting the pool.
//!
//! ZFS keeps three kinds of extra disks apart. A cache (L2ARC) only holds
//! copies of data, so losing it loses nothing and one disk is enough. A
//! special vdev holds the pool's metadata and small files: losing it loses
//! the pool, so it is only added as a mirror. Data vdevs add space and match
//! the pool's redundancy.

use enzimos_server_protocol::{PoolKind, PoolLayout, PoolVdev, StorageDisk};
use serde_json::{Value, json};

use super::pools::{PlannedDisk, capacity, check_identities, rehearse, select_empty, uneven};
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
        // ZFS wants -f for disks of different sizes, and for a group that is
        // built differently from the pool's others.
        let mut c: Vec<String> = ["zpool", "add", "-f", "-o", "ashift=12", name]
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

fn busy_pool(name: &str) -> Refusal {
    Refusal(
        "operation-running",
        format!("{name} is busy with a check or a replacement"),
    )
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
            return Err(busy_pool(&pool.name));
        }
        let inventory = inventory::gather(&self.state.durable_checked()?)?;
        let disks = select_empty(&ids(params)?, &inventory)?;
        let commands = add_commands(&pool, role, &disks)?;
        commands.iter().take(1).try_for_each(|c| rehearse(c))?;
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
            "usedPerDiskBytes": if role == "cache" { None } else { uneven(pool.kind, &sizes) },
            "contents": super::erase::review(&disks)?,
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
    check_identities(&disks, &inventory::gather(&state.durable_checked()?)?)?;
    if pool.kind == PoolKind::Zfs
        && let (_, Some(busy)) = vdevs(&pool.name)
    {
        return Err(Refusal("operation-running", busy));
    }
    if super::health::pool_busy(&pool.name) {
        return Err(busy_pool(&pool.name));
    }
    // From the checked plan values, never from a stored command list.
    let commands = add_commands(&pool, role, &disks)?;
    commands.iter().take(1).try_for_each(|c| rehearse(c))?;
    progress("pool-add");
    let Some((first, rest)) = commands.split_first() else {
        return Err(Refusal("plan-invalid", "nothing to do".into()));
    };
    let mut changes = super::erase::Changes::default();
    let prepared = super::erase::erase_all(plan, &disks, &mut changes)?;
    let args: Vec<&str> = first[1..].iter().map(String::as_str).collect();
    super::erase::handoff(&prepared, || run("command-failed", &first[0], &args))
        .map_err(|e| changes.fail(e))?;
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

/// An older pool can lack the feature, and ZFS would then refuse the disk
/// after it was erased.
fn check_expandable(pool: &str) -> Result<(), Refusal> {
    let feature = run(
        "command-failed",
        "zpool",
        &["get", "-H", "-o", "value", "feature@raidz_expansion", pool],
    )?;
    if matches!(feature.trim(), "enabled" | "active") {
        return Ok(());
    }
    Err(Refusal(
        "pool-unsupported",
        format!("{pool} was made by an older ZFS that can't widen RAIDZ"),
    ))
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
        let inventory = inventory::gather(&self.state.durable_checked()?)?;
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
        if raidz {
            check_expandable(&pool.name)?;
        }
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
            "contents": super::erase::review(std::slice::from_ref(&disk))?,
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
                check_identities(&disks, &inventory::gather(&state.durable_checked()?)?)?;
                let (vdevs, activity) = vdevs(&pool.name);
                if let Some(busy) = activity {
                    return Err(Refusal("operation-running", busy));
                }
                let target = attach_target(&vdevs, param_str(&plan, "vdev")?)?;
                if target.kind != param_str(&plan, "vdevKind")? {
                    return Err(Refusal("plan-stale", "the vdev changed".into()));
                }
                let raidz = target.kind.starts_with("raidz");
                if raidz {
                    check_expandable(&pool.name)?;
                }
                let vdev_arg = if raidz {
                    target.name.clone()
                } else {
                    target.disks[0].clone()
                };
                progress(if raidz { "pool-expand" } else { "pool-mirror" });
                let mut changes = super::erase::Changes::default();
                let prepared =
                    super::erase::erase_all(&plan, std::slice::from_ref(disk), &mut changes)?;
                run(
                    "command-failed",
                    "zpool",
                    &["set", "autoexpand=on", &pool.name],
                )
                .map_err(|e| changes.fail(e))?;
                changes.done(format!("autoexpand was turned on for {}", pool.name));
                super::erase::handoff(&prepared, || {
                    run(
                        "attach-failed",
                        "zpool",
                        &["attach", &pool.name, &vdev_arg, &disk.by_id],
                    )
                })
                .map_err(|e| changes.fail(e))?;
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
/// the disk keeps whatever is on it until the owner erases it.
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
    if disk.identity_shared {
        return Err(super::erase::shared_identity(disk));
    }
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

/// Refuses a cache disk that also holds another part of the pool: taking
/// the cache out would forget a disk the pool still uses.
fn cache_only(pool: &ManagedPool, disk: &StorageDisk) -> Result<(), Refusal> {
    let all = leaves(pool)?;
    let name = parent_disk(&disk.by_id).map_err(|e| Refusal("plan-stale", e))?;
    let on_disk: Vec<&Leaf> = all.iter().filter(|l| l.disk == name).collect();
    only_cache(&on_disk, &disk.disk.model).map(|_| ())
}

impl Provider for PoolRemoveDevice {
    fn name(&self) -> &'static str {
        "pool-remove-device"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find_pool(&self.state, param_str(params, "pool")?)?;
        let inventory = inventory::gather(&self.state.durable_checked()?)?;
        let (vdev, disk) = cache_disk(&pool.name, &inventory, param_str(params, "disk")?)?;
        cache_only(&pool, &disk)?;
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
                let inventory = inventory::gather(&state.durable_checked()?)?;
                let (vdev, disk) = cache_disk(&pool.name, &inventory, param_str(&plan, "disk")?)?;
                if plan["vdev"] != vdev.as_str() {
                    return Err(Refusal("plan-stale", "the cache changed".into()));
                }
                cache_only(&pool, &disk)?;
                progress("pool-remove-device");
                run("command-failed", "zpool", &["remove", &pool.name, &vdev])?;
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

/// One device of a ZFS pool, as its status lists it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leaf {
    pub pool_guid: String,
    pub guid: String,
    /// `data`, or the section it is under (`cache`, `logs`, `spares`,
    /// `special`, `dedup`).
    pub role: String,
    /// The path ZFS names it by.
    pub path: String,
    /// The whole disk it is on, as a kernel name (`sdb`).
    pub disk: String,
}

/// The first token of every row of a `zpool status` configuration.
pub fn config_rows(status: &str) -> Vec<String> {
    let mut in_config = false;
    let mut out = Vec::new();
    for line in status.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("config:") {
            in_config = true;
            continue;
        }
        if trimmed.starts_with("errors:") {
            in_config = false;
        }
        let token = trimmed.split_whitespace().next().unwrap_or_default();
        if in_config && !token.is_empty() && token != "NAME" {
            out.push(token.to_owned());
        }
    }
    out
}

/// Every device of a pool from its `zpool status -P` and `zpool status -g`
/// output, row by row, with the disk each is on. The whole topology must
/// be readable: a missing device, an unknown row or a disk that can't be
/// found refuses.
pub fn leaves_from(
    pool: &str,
    pool_guid: &str,
    by_path: &str,
    by_guid: &str,
    disk_of: impl Fn(&str) -> Result<String, String>,
) -> Result<Vec<Leaf>, Refusal> {
    let unreadable = |why: String| Refusal("plan-stale", format!("{pool}: {why}"));
    let paths = config_rows(by_path);
    let guids = config_rows(by_guid);
    if paths.is_empty() || paths.len() != guids.len() {
        return Err(unreadable("its devices can't be read completely".into()));
    }
    let digits = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
    let mut role = "data".to_owned();
    let mut out = Vec::new();
    for (path, guid) in paths.iter().zip(&guids) {
        if ["cache", "logs", "spares", "special", "dedup"].contains(&path.as_str()) {
            role = path.clone();
        } else if super::erase::group_row(path, pool) {
        } else if path.starts_with('/') && digits(guid) {
            out.push(Leaf {
                pool_guid: pool_guid.to_owned(),
                guid: guid.clone(),
                role: role.clone(),
                path: path.clone(),
                disk: disk_of(path).map_err(unreadable)?,
            });
        } else if digits(path) {
            return Err(unreadable(format!(
                "device {path} is missing; replace it first"
            )));
        } else {
            return Err(unreadable(format!("an unrecognised device row {path}")));
        }
    }
    Ok(out)
}

/// The whole disk a device path is on, as a kernel name, from sysfs.
pub fn parent_disk(path: &str) -> Result<String, String> {
    let real = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{path} has no name"))?;
    let sys = std::fs::canonicalize(format!("/sys/class/block/{name}"))
        .map_err(|e| format!("{name}: {e}"))?;
    if sys
        .join("partition")
        .try_exists()
        .map_err(|e| format!("{name}: {e}"))?
    {
        sys.parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{name} has no disk"))
    } else {
        Ok(name)
    }
}

/// Every device of a ZFS pool, see [`leaves_from`].
pub fn leaves(pool: &ManagedPool) -> Result<Vec<Leaf>, Refusal> {
    let guid = run(
        "command-failed",
        "zpool",
        &["get", "-H", "-o", "value", "guid", &pool.name],
    )?;
    let by_path = run("command-failed", "zpool", &["status", "-P", &pool.name])?;
    let by_guid = run("command-failed", "zpool", &["status", "-g", &pool.name])?;
    leaves_from(&pool.name, guid.trim(), &by_path, &by_guid, parent_disk)
}

/// The cache device on a disk that holds nothing else of the pool.
pub fn only_cache<'a>(on_disk: &[&'a Leaf], model: &str) -> Result<&'a Leaf, Refusal> {
    match on_disk {
        [leaf] if leaf.role == "cache" => Ok(leaf),
        [] => Err(Refusal(
            "plan-stale",
            format!("{model} is no longer part of the pool"),
        )),
        _ => Err(Refusal(
            "request-invalid",
            format!(
                "{model} also holds another part of the pool; it can't be taken out as a cache"
            ),
        )),
    }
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
pub fn kernel_disk(path: &str) -> Option<String> {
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
    let inventory = inventory::gather(&state.durable_checked()?)?;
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
        if super::health::pool_busy(&pool.name) {
            continue;
        }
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
        crate::apps::custom::check_storage(Some(name), None)?;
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
        let replicas = if pool.kind == PoolKind::Zfs {
            crate::replication::deletion_review(name)?
        } else {
            vec![]
        };
        Ok(json!({
            "name": name,
            "confirm": name,
            "identity": identity,
            "kind": pool.kind,
            "destroys": true,
            "dependents": {
                "replicas":replicas,
                "shares": deps.shares,
                "apps": deps.apps.iter().map(|(id, n)| json!({ "id": id, "name": n })).collect::<Vec<_>>(),
                "backups": deps.backups,
                "datasets": deps.datasets,
                "snapshots": deps.snapshots,
            },
            "disks": disks,
            "stepIds": ["pool-stop-apps", "pool-remove-shares", "pool-destroy"],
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
    let _guard = crate::apps::custom::storage_guard()?;
    crate::apps::custom::check_storage(Some(&name), None)?;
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
    if (pool.kind == PoolKind::Zfs
        && planned["replicas"] != json!(crate::replication::deletion_review(&name)?))
        || list("shares") != sorted(deps.shares.clone())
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
    let _ = std::fs::remove_dir(&path);
    state.update_durable(|s| {
        s.pools.retain(|p| p.name != name);
        s.snapshot_policies
            .retain(|k, _| k != &name && !k.starts_with(&prefix));
        s.checks.retain(|k, _| !k.starts_with(&prefix));
        Ok(())
    })?;
    // The disks keep their old data until the owner erases them.
    Ok(json!({ "destroyed": name, "disks": disks.len() }))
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
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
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
            "zpool add -f -o ashift=12 tank cache /dev/disk/by-id/ata-1"
        );
        let c = add_commands(&pool(PoolLayout::Raidz1), "special", &[disk(1), disk(2)]).unwrap();
        assert_eq!(
            c[0].join(" "),
            "zpool add -f -o ashift=12 tank special mirror /dev/disk/by-id/ata-1 /dev/disk/by-id/ata-2"
        );
        assert_eq!(c[1].join(" "), "zfs set special_small_blocks=64K tank");
        assert!(add_commands(&pool(PoolLayout::Raidz1), "special", &[disk(1)]).is_err());
        let c = add_commands(&pool(PoolLayout::Mirror), "data", &[disk(1), disk(2)]).unwrap();
        assert_eq!(
            c[0].join(" "),
            "zpool add -f -o ashift=12 tank mirror /dev/disk/by-id/ata-1 /dev/disk/by-id/ata-2"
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
        // another disk's, which the review didn't name.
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

    const BY_PATH: &str = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME STATE\n\ttank ONLINE\n\t  mirror-0 ONLINE\n\t    /dev/disk/by-id/ata-A-part1 ONLINE\n\t    /dev/disk/by-id/ata-B-part1 ONLINE\n\tcache\n\t  /dev/disk/by-id/ata-A-part2 ONLINE\n\nerrors: No known data errors\n";
    const BY_GUID: &str = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME STATE\n\ttank ONLINE\n\t  111 ONLINE\n\t    222 ONLINE\n\t    333 ONLINE\n\tcache\n\t  444 ONLINE\n\nerrors: No known data errors\n";

    fn disk_of(path: &str) -> Result<String, String> {
        match path {
            p if p.contains("ata-A") => Ok("sda".into()),
            p if p.contains("ata-B") => Ok("sdb".into()),
            p => Err(format!("{p} can't be found")),
        }
    }

    #[test]
    fn the_whole_topology_must_be_readable() {
        let all = leaves_from("tank", "9", BY_PATH, BY_GUID, disk_of).unwrap();
        let summary: Vec<(&str, &str, &str)> = all
            .iter()
            .map(|l| (l.guid.as_str(), l.role.as_str(), l.disk.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("222", "data", "sda"),
                ("333", "data", "sdb"),
                ("444", "cache", "sda")
            ]
        );
        // A device that is gone is listed by its GUID: the topology isn't
        // complete.
        let degraded = BY_PATH.replace("/dev/disk/by-id/ata-B-part1", "5309481432837046519");
        let refused = leaves_from("tank", "9", &degraded, BY_GUID, disk_of).unwrap_err();
        assert!(refused.1.contains("is missing"), "{}", refused.1);
        // A disk that can't be found.
        let unknown = BY_PATH.replace("ata-B", "ata-C");
        let refused = leaves_from("tank", "9", &unknown, BY_GUID, disk_of).unwrap_err();
        assert!(refused.1.contains("can't be found"), "{}", refused.1);
        // The two listings don't line up.
        let short = BY_GUID.replace("\t  444 ONLINE\n", "");
        assert!(leaves_from("tank", "9", BY_PATH, &short, disk_of).is_err());
        let odd = BY_PATH.replace("mirror-0", "weird-0");
        assert!(leaves_from("tank", "9", &odd, BY_GUID, disk_of).is_err());
    }

    #[test]
    fn a_cache_disk_that_holds_more_of_the_pool_stays() {
        let all = leaves_from("tank", "9", BY_PATH, BY_GUID, disk_of).unwrap();
        let on = |disk: &str| all.iter().filter(|l| l.disk == disk).collect::<Vec<_>>();
        let refused = only_cache(&on("sda"), "SSD").unwrap_err();
        assert!(
            refused.1.contains("also holds another part"),
            "{}",
            refused.1
        );
        assert!(only_cache(&on("sdb"), "HDD").is_err());
        let cache_only = BY_PATH.replace("ata-A-part2", "ata-C");
        let disk_of_c = |p: &str| {
            if p.contains("ata-C") {
                Ok("sdc".to_owned())
            } else {
                disk_of(p)
            }
        };
        let all = leaves_from("tank", "9", &cache_only, BY_GUID, disk_of_c).unwrap();
        let on_c: Vec<&Leaf> = all.iter().filter(|l| l.disk == "sdc").collect();
        assert_eq!(only_cache(&on_c, "SSD").unwrap().guid, "444");
    }

    #[test]
    fn a_pool_lists_its_devices_by_role() {
        let status = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME STATE\n\ttank ONLINE\n\t  /dev/disk/by-id/ata-A-part1 ONLINE\n\tcache\n\t  /dev/disk/by-id/ata-A-part2 ONLINE\n\t  /dev/disk/by-id/ata-C-part1 ONLINE\n\nerrors: No known data errors\n";
        assert_eq!(
            member_roles(status),
            [
                ("data".to_owned(), "/dev/disk/by-id/ata-A-part1".to_owned()),
                ("cache".to_owned(), "/dev/disk/by-id/ata-A-part2".to_owned()),
                ("cache".to_owned(), "/dev/disk/by-id/ata-C-part1".to_owned())
            ]
        );
    }
}
