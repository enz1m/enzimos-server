//! Btrfs mirror mount verification and crash-safe disk replacement.
//! Mounts explicitly name every mirror disk and verify mounted devices against the pool's list so reconnected replaced disks cannot serve stale data.
//! A replacement is recorded before its copy starts; after an interruption the disks themselves tell how far it came.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use enzimos_server_protocol::{PoolKind, PoolLayout, SecondCopy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::encryption::LockedString;
use super::pool_crypto::{self, PendingMappings};
use super::state::{Away, LuksMember, ManagedPool, StateFiles};
use super::{POOL_ROOT, health, inventory, run, try_run, zfs_older};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// Closed: it was opened with a disk that was replaced before.
const WRONG_DISK: &str = "wrong-disk";
/// Closed: it was opened with a disk that isn't in the pool's list.
const UNKNOWN_DISK: &str = "unknown-disk";
/// On the way to one of the two above.
const CLOSING: &str = "wrong-disk-closing";
/// Like the two above, but something still uses it. The names follow a colon.
const IN_USE: &str = "wrong-disk-in-use";
/// Open with a disk missing, only for the replacement.
const REBUILDING: &str = "rebuilding";

pub const READ_ONLY: &str = "read-only";

// Reason prefixes; disk IDs follow a colon.
const OTHER_DISKS: &str = "other-disks";
const OLD_DATA: &str = "old-data";

/// Encrypted, and not unlocked since the settings came.
pub const LOCKED: &str = "manual-unlock-required";
/// Encrypted, and closed because a disk is missing.
const MISSING: &str = "missing-member";
const NO_ANSWER: &str = "disk-no-answer";
/// Encrypted, and closed because all of its disks were pulled out.
const PULLED: &str = "disks-pulled";
/// Like the one above, but something still uses it. The names follow a colon.
const PULLED_IN_USE: &str = "disks-pulled-in-use";

/// Whether a pool is fenced for a reason from here.
pub fn is_fence(reason: &str) -> bool {
    [WRONG_DISK, UNKNOWN_DISK, CLOSING, REBUILDING, READ_ONLY].contains(&reason)
        || reason.starts_with(IN_USE)
        || reason.starts_with(PULLED)
        || reason.starts_with(OTHER_DISKS)
        || reason.starts_with(OLD_DATA)
        || reason.starts_with(zfs_older::OLDER)
}

/// A replacement that hasn't finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Replacement {
    pub pool: String,
    pub old: String,
    /// The new disk of an encrypted pool, once it is encrypted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<LuksMember>,
    /// The new disk's partition in an array, by its partition table UUID.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub partition: String,
}

/// What was stopped to close a pool, started again when it is back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stopped {
    pub docker: bool,
    pub containers: BTreeSet<String>,
    pub vms: BTreeSet<String>,
}

/// The devices each pool was last found mounted from, all of them its own.
static CHECKED: LazyLock<Mutex<BTreeMap<String, Vec<String>>>> = LazyLock::new(Mutex::default);
/// The disks that were connected when a closed pool was last tried.
static TRIED: LazyLock<Mutex<BTreeMap<String, BTreeSet<String>>>> = LazyLock::new(Mutex::default);
/// When a pool's second copies were last tried.
static COPIED: LazyLock<Mutex<BTreeMap<String, Instant>>> = LazyLock::new(Mutex::default);
/// The pools for which that didn't end well, with the reason.
static UNREPAIRED: Mutex<BTreeMap<String, SecondCopy>> = Mutex::new(BTreeMap::new());
/// Pools whose disks are read completely before another one is copied to.
static READING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Looks at a pool's disks again at the next check.
pub fn recheck(pool: &str) {
    CHECKED.lock().expect("checked pools").remove(pool);
}

fn is_mirror(pool: &ManagedPool) -> bool {
    pool.kind == PoolKind::Btrfs && pool.layout == PoolLayout::Mirror
}

/// The kernel names of the devices a mounted btrfs file system uses.
pub fn mounted_devices(uuid: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(format!("/sys/fs/btrfs/{uuid}/devices"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

pub(super) fn has_disk(uuid: &str) -> bool {
    mounted_devices(uuid).iter().any(|d| is_connected(d))
}

/// Whether a device is still there. An encrypted one stays open when the disk
/// under it is gone.
pub(super) fn is_connected(device: &str) -> bool {
    let there = |name: &str| Path::new("/sys/class/block").join(name).exists();
    let below = disks_under(device);
    there(device) && below.iter().all(|disk| there(disk))
}

/// Whether a pool is still mounted though every device it was mounted from is
/// gone. A disk that comes back is a new device, which the kernel doesn't use.
fn is_pulled(pool: &ManagedPool) -> bool {
    all_gone(&mounted_devices(&pool.uuid), is_connected)
}

fn all_gone(devices: &[String], connected: impl Fn(&str) -> bool) -> bool {
    !devices.is_empty() && !devices.iter().any(|d| connected(d))
}

/// Whether an open encrypted device has lost the disk under it for good.
pub(super) fn is_left_behind(mapper: &str) -> bool {
    std::fs::canonicalize(Path::new("/dev/mapper").join(mapper))
        .ok()
        .and_then(|device| Some(device.file_name()?.to_string_lossy().into_owned()))
        .is_some_and(|device| !is_connected(&device))
}

/// The disk under an open encrypted device; none for a disk itself.
fn disks_under(device: &str) -> Vec<String> {
    names_in(&format!("/sys/class/block/{device}/slaves"))
}

fn names_in(folder: &str) -> Vec<String> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Whether a pool is mounted from this disk, named as the kernel does.
pub fn uses(pool: &ManagedPool, disk: &str) -> bool {
    mounted_devices(&pool.uuid)
        .iter()
        .any(|device| device == disk || disks_under(device).iter().any(|d| d == disk))
}

fn is_mapper_of(pool: &str, name: &str) -> bool {
    name.strip_prefix(&pool_crypto::mapper_name(pool, ""))
        .is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn mappers(pool: &str) -> Vec<(String, String)> {
    names_in("/sys/class/block")
        .into_iter()
        .filter_map(|device| {
            let name =
                std::fs::read_to_string(format!("/sys/class/block/{device}/dm/name")).ok()?;
            let name = name.trim().to_owned();
            is_mapper_of(pool, &name).then_some((device, name))
        })
        .collect()
}

/// Closes a pool's encrypted devices, except the ones to `keep`.
pub fn close_mappers(pool: &ManagedPool, keep: &[LuksMember]) {
    if !pool.encrypted {
        return;
    }
    for (_, name) in mappers(&pool.name) {
        if !keep.iter().any(|m| m.mapper == name) {
            close_mapper(&name);
        }
    }
}

pub fn close_mapper(name: &str) {
    for _ in 0..5 {
        // Something can still be looking at a device that was just opened.
        let _ = try_run("udevadm", &["settle"]);
        if !Path::new("/dev/mapper").join(name).exists()
            || try_run("cryptsetup", &["close", name]).is_some()
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    tracing::warn!(name, "an encrypted disk is still open");
}

pub fn contents(pool: &ManagedPool, disk: &str) -> Option<String> {
    if !pool.encrypted {
        return by_id(disk);
    }
    let name = &inventory::answering()
        .into_iter()
        .find(|d| d.id == disk)?
        .name;
    mapper_on(pool, name)
}

fn mapper_on(pool: &ManagedPool, disk: &str) -> Option<String> {
    mappers(&pool.name)
        .into_iter()
        .find(|(device, _)| disks_under(device).iter().any(|d| d == disk))
        .map(|(_, name)| format!("/dev/mapper/{name}"))
}

/// The arguments of a copy to a new disk. Refuses one that isn't encrypted
/// for a pool that is. With `avoid`, it is read from the other disks: the old
/// one may hold old data.
pub fn replace_args<'a>(
    pool: &ManagedPool,
    devid: &'a str,
    target: &'a str,
    path: &'a str,
    avoid: bool,
) -> Result<Vec<&'a str>, Refusal> {
    let encrypted = target
        .strip_prefix("/dev/mapper/")
        .is_some_and(|name| is_mapper_of(&pool.name, name));
    if pool.encrypted && !encrypted {
        return Err(Refusal(
            "replace-failed",
            format!("{} is encrypted, but its new disk isn't", pool.name),
        ));
    }
    let mut args = vec!["replace", "start", "-B", "-f"];
    args.extend(avoid.then_some("-r"));
    args.extend([devid, target, path]);
    Ok(args)
}

// Pull/died disks remain in btrfs device lists but are not wrong disks.
fn live_disks(uuid: &str) -> Result<Vec<String>, Refusal> {
    live_from(uuid, &inventory::passive())
}

pub(super) fn live_from(
    uuid: &str,
    disks: &[enzimos_server_protocol::Disk],
) -> Result<Vec<String>, Refusal> {
    let devices: Vec<String> = mounted_devices(uuid)
        .into_iter()
        .filter(|name| is_connected(name))
        .collect();
    devices
        .iter()
        .map(|name| {
            let below = disks_under(name).pop().unwrap_or_else(|| name.clone());
            super::layout::kernel_disk(&format!("/dev/{below}"))
                .and_then(|disk| disks.iter().find(|d| d.name == disk))
                .map(|d| d.id.clone())
                .ok_or_else(|| Refusal("lsblk-failed", format!("{name} can't be identified now")))
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Own,
    /// An expansion that was cut short added these.
    Grown(Vec<String>),
    /// Has a disk that was replaced before.
    Old,
    /// Has a disk that isn't known, in place of one of its own.
    Unknown,
}

fn judge(recorded: &[String], replaced: &[String], adding: &[String], live: &[String]) -> Verdict {
    let extra: Vec<String> = live
        .iter()
        .filter(|d| !recorded.contains(d) && !adding.contains(d))
        .cloned()
        .collect();
    if extra.is_empty() {
        Verdict::Own
    } else if extra.iter().any(|d| replaced.contains(d)) {
        Verdict::Old
    } else if recorded.iter().all(|d| live.contains(d)) {
        Verdict::Grown(extra)
    } else {
        Verdict::Unknown
    }
}

fn replacements(state: &StateFiles, pool: &str) -> Vec<(String, String)> {
    let durable = state.durable();
    let own = durable.pools.iter().find(|p| p.name == pool);
    durable
        .replacements
        .into_iter()
        .filter(|(_, r)| r.pool == pool && own.is_some_and(|p| p.disks.contains(&r.old)))
        .map(|(new, r)| (new, r.old))
        .collect()
}

fn verdict(state: &StateFiles, pool: &ManagedPool) -> Result<Verdict, Refusal> {
    let live = live_disks(&pool.uuid)?;
    if let Some(id) = live.iter().find(|id| id.starts_with("name-")) {
        // It can't be told apart from another disk.
        return Err(Refusal(
            "disk-no-identity",
            format!("{id} has no serial number"),
        ));
    }
    let replacements = replacements(state, &pool.name);
    // The copy was complete, and yet the old disk is used.
    for (new, old) in &replacements {
        if live.contains(old) && !live.contains(new) {
            answers(new)?;
            if has_taken_over(pool, new) {
                return Ok(Verdict::Old);
            }
        }
    }
    let durable = state.durable();
    let replaced: Vec<String> = durable
        .replaced_disks
        .into_iter()
        .filter(|(_, p)| *p == pool.name)
        .map(|(id, _)| id)
        .collect();
    let adding: Vec<String> = replacements.into_iter().map(|(new, _)| new).collect();
    Ok(judge(&pool.disks, &replaced, &adding, &live))
}

/// Disks a mounted btrfs pool has that its record misses, from an expansion
/// that was cut short.
pub fn grown(state: &StateFiles, pool: &ManagedPool) -> Vec<String> {
    let fenced = state.runtime().locked_pools.contains_key(&pool.name);
    match verdict(state, pool) {
        Ok(Verdict::Grown(ids)) if !fenced => ids,
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Super {
    /// Its device id there: 0 while it is still being copied to.
    device: u64,
    generation: u64,
    devices: u64,
    /// Where its newest tree and its log of synced files are. The log is 0
    /// when nothing was synced since `generation`.
    root: u64,
    log: u64,
}

fn superblock(path: &str, uuid: &str) -> Option<Super> {
    let shown = try_run("btrfs", &["inspect-internal", "dump-super", path])?;
    parse_super(&shown, uuid)
}

// Refuses while a disk is silent so nothing decides as if it held nothing.
fn answers(disk: &str) -> Result<(), Refusal> {
    let silent = super::silent::disks();
    if silent.is_empty() {
        return Ok(());
    }
    let disks = inventory::passive();
    if disks.is_empty()
        || disks
            .iter()
            .any(|d| d.id == disk && silent.contains(&d.name))
    {
        return Err(Refusal(NO_ANSWER, format!("{disk} doesn't answer")));
    }
    Ok(())
}

fn device_id(pool: &ManagedPool, disk: &str) -> Option<u64> {
    superblock(&contents(pool, disk)?, &pool.uuid).map(|s| s.device)
}

fn parse_super(shown: &str, uuid: &str) -> Option<Super> {
    let field = |name: &str| {
        shown.lines().find_map(|l| {
            let (key, value) = l.split_once(char::is_whitespace)?;
            (key == name).then(|| value.trim())
        })
    };
    if !super::superblock_verified(shown) || field("fsid")? != uuid {
        return None;
    }
    let number = |name| field(name)?.parse().ok();
    Some(Super {
        device: number("dev_item.devid")?,
        generation: number("generation")?,
        devices: number("num_devices")?,
        root: number("root")?,
        log: number("log_root")?,
    })
}

// One generation behind still counts as current: a power cut can split writes across two disks.
fn up_to_date(disk: &Super, newest: u64) -> bool {
    disk.generation + 1 >= newest
}

fn newest(found: &BTreeMap<String, Super>) -> Option<u64> {
    found
        .values()
        .filter(|s| s.device > 0)
        .map(|s| s.generation)
        .max()
}

fn complete(found: &BTreeMap<String, Super>) -> Option<Vec<String>> {
    let newest = newest(found)?;
    let own: Vec<(&String, &Super)> = found
        .iter()
        .filter(|(_, s)| s.device > 0 && up_to_date(s, newest))
        .collect();
    let devices: BTreeSet<u64> = own.iter().map(|(_, s)| s.device).collect();
    let all = own.len() > 1
        && own.len() == devices.len()
        && own.iter().all(|(_, s)| s.devices == own.len() as u64);
    all.then(|| own.into_iter().map(|(id, _)| id.clone()).collect())
}

fn behind(found: &BTreeMap<String, Super>, own: &[String]) -> Option<String> {
    let newest = newest(found)?;
    own.iter()
        .find(|id| {
            found
                .get(*id)
                .is_some_and(|s| s.device > 0 && !up_to_date(s, newest))
        })
        .cloned()
}

/// Whether each of these disks has what was saved last.
pub fn are_current(uuid: &str, devices: &[&str]) -> bool {
    let read = |d: &&str| Some(((*d).to_owned(), superblock(d, uuid)?));
    let found: BTreeMap<String, Super> = devices.iter().filter_map(read).collect();
    let own: Vec<String> = found.keys().cloned().collect();
    found.len() == devices.len() && behind(&found, &own).is_none()
}

fn on_disks(pool: &ManagedPool) -> BTreeMap<String, Super> {
    let mut found = BTreeMap::new();
    if !is_mirror(pool) || !mounted_devices(&pool.uuid).is_empty() {
        return found;
    }
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    for disk in inventory::passive() {
        if super::silent::is(&disk.name) {
            continue;
        }
        let path = if pool.encrypted {
            mapper_on(pool, &disk.name)
        } else {
            links.get(&disk.name).cloned()
        };
        let Some(on_disk) = path.and_then(|path| superblock(&path, &pool.uuid)) else {
            continue;
        };
        if disk.id.starts_with("name-") || found.insert(disk.id, on_disk).is_some() {
            return BTreeMap::new();
        }
    }
    found
}

/// Connected disks holding all newest mirror data when they differ from the recorded list; excludes `replaced` disks.
pub fn other_disks(pool: &ManagedPool, replaced: &BTreeMap<String, String>) -> Option<Vec<String>> {
    complete(&on_disks(pool)).filter(|disks| {
        disks.iter().collect::<BTreeSet<_>>() != pool.disks.iter().collect::<BTreeSet<_>>()
            && !disks.iter().any(|d| replaced.get(d) == Some(&pool.name))
    })
}

/// Opens a mirror from restored settings, which can be older than its last
/// replacement. `true` when it uses other disks than the settings say.
pub fn mount_restored(
    state: &StateFiles,
    pool: &mut ManagedPool,
    durable: &mut super::state::Durable,
) -> Result<bool, Refusal> {
    if pool.encrypted {
        fence(state, &pool.name, Some(LOCKED))?;
        return Err(Refusal(
            "manual-unlock-required",
            format!("{} is encrypted; unlock it on the Storage page", pool.name),
        ));
    }
    let found = on_disks(pool);
    let other = other_disks(pool, &durable.replaced_disks);
    if let Some(now) = &other {
        take_disks(pool, durable, now);
    } else if let Some(old) = behind(&found, &pool.disks) {
        // Not known to have been away, so it could be one that was replaced.
        durable.one_copy.remove(&pool.name);
        fence(state, &pool.name, Some(&format!("{OLD_DATA}:{old}")))?;
        return Err(Refusal(
            "missing-member",
            format!("{old} holds older data than the pool's other disks"),
        ));
    }
    mount_as(state, pool, durable.foreign.contains(&pool.name))?;
    crate::vms::on_pool::adopt_library(&pool.name);
    Ok(other.is_some())
}

fn take_disks(pool: &mut ManagedPool, durable: &mut super::state::Durable, now: &[String]) {
    let connected: Vec<String> = inventory::passive().into_iter().map(|d| d.id).collect();
    for old in pool
        .disks
        .iter()
        .filter(|d| !now.contains(d) && connected.contains(d))
    {
        durable
            .replaced_disks
            .insert(old.clone(), pool.name.clone());
    }
    for id in now {
        durable.replaced_disks.remove(id);
    }
    durable.replacements.retain(|_, r| r.pool != pool.name);
    // Compared once more, as the list may be out of date in other ways too.
    durable.one_copy.insert(pool.name.clone());
    pool.disks = now.to_vec();
    if let Some(p) = durable.pools.iter_mut().find(|p| p.name == pool.name) {
        p.disks = now.to_vec();
        p.luks_members = pool.luks_members.clone();
    }
}

/// `pool-use-disks`: `{pool}`. Goes on with the disks that hold a closed
/// mirror's newest data, whatever its list says.
pub struct UseDisks {
    pub state: StateFiles,
}

impl Provider for UseDisks {
    fn name(&self) -> &'static str {
        "pool-use-disks"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "pool")?;
        let durable = self.state.durable_checked()?;
        let (pool, now) = usable(&durable, name)?;
        let disks: Vec<Value> = inventory::passive()
            .into_iter()
            .filter(|d| now.contains(&d.id))
            .map(|d| {
                json!({ "id": d.id, "model": d.model, "serial": d.serial, "sizeBytes": d.size_bytes })
            })
            .collect();
        Ok(json!({
            "pool": name,
            "use": now,
            "disks": disks,
            "was": pool.disks,
            "stepIds": ["use-disks"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || use_disks(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn usable(
    durable: &super::state::Durable,
    name: &str,
) -> Result<(ManagedPool, Vec<String>), Refusal> {
    let pools = &durable.pools;
    let pool = pools
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.into()))?;
    let now = other_disks(pool, &durable.replaced_disks).ok_or_else(|| {
        Refusal(
            "plan-stale",
            format!("the connected disks don't hold all of {name}'s newest data"),
        )
    })?;
    if let Some((id, other)) = now.iter().find_map(|id| {
        let other = pools
            .iter()
            .find(|p| p.name != name && p.disks.contains(id))?;
        Some((id, &other.name))
    }) {
        return Err(Refusal("disk-in-use", format!("{id} is part of {other}")));
    }
    Ok((pool.clone(), now))
}

fn use_disks(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let name = super::param_str(plan, "pool")?;
    let key = format!("{name}/replace");
    if health::pool_busy(name) || !health::claim(&key) {
        return Err(Refusal("operation-running", format!("{name} is busy")));
    }
    let used = (|| {
        progress("use-disks");
        let (_, now) = usable(&state.durable_checked()?, name)?;
        if json!(now) != plan["use"] {
            return Err(Refusal(
                "plan-stale",
                format!("the disks of {name} changed since the review"),
            ));
        }
        let pool = state.update_durable(|s| {
            let Some(mut pool) = s.pools.iter().find(|p| p.name == name).cloned() else {
                return Err(Refusal("pool-not-found", name.into()));
            };
            take_disks(&mut pool, s, &now);
            Ok(pool)
        })?;
        TRIED.lock().expect("tried pools").remove(name);
        reopen(state, &pool, false)?;
        if mounted_devices(&pool.uuid).is_empty() {
            return Err(Refusal("mount-failed", format!("{name} did not open")));
        }
        Ok(json!({ "pool": name, "disks": now }))
    })();
    health::release(&key);
    used
}

/// Whether the new disk of a replacement took the old one's place: from then
/// on the pool's data is on it, whatever the saved list says.
pub fn has_taken_over(pool: &ManagedPool, new: &str) -> bool {
    device_id(pool, new).is_some_and(|id| id > 0)
}

/// Whether a disk carries a copy for the pool that never finished. While it is
/// locked, a disk of an encrypted pool is known by its encryption header.
pub fn is_unfinished(pool: &ManagedPool, disk: &str, attempt: &Replacement) -> bool {
    if pool.kind == PoolKind::Array {
        return by_id(disk).is_some_and(|path| super::array::holds(&path, &attempt.partition));
    }
    match device_id(pool, disk) {
        Some(id) => id == 0,
        None => attempt.member.as_ref().is_some_and(|member| {
            by_id(disk)
                .and_then(|path| try_run("cryptsetup", &["luksUUID", &path]))
                .is_some_and(|uuid| uuid.trim() == member.luks_uuid)
        }),
    }
}

fn by_id(disk: &str) -> Option<String> {
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    let disks = inventory::answering();
    let name = &disks.iter().find(|d| d.id == disk)?.name;
    links.get(name).cloned()
}

/// The lasting names (`/dev/disk/by-id/…`) of disks.
pub fn named(state: &StateFiles, ids: &[String]) -> Result<Vec<String>, Refusal> {
    let mut disks = inventory::passive();
    if ids.iter().any(|id| !disks.iter().any(|d| d.id == *id)) {
        // Some disks only tell their serial number through SMART.
        disks = inventory::gather(&state.durable_checked()?)?
            .into_iter()
            .map(|d| d.disk)
            .collect();
    }
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    ids.iter()
        .map(|id| {
            disks
                .iter()
                .find(|d| d.id == *id && !super::silent::is(&d.name))
                .and_then(|d| links.get(&d.name).cloned())
                .ok_or_else(|| Refusal("missing-member", format!("{id} is not connected")))
        })
        .collect()
}

/// Another system can have made one of its subvolumes the default.
pub const OPTIONS: &str = "noatime,compress=zstd:1,subvolid=5";

/// The options for a pool. One from another system doesn't go on with a balance started there.
pub fn options_for(foreign: bool) -> String {
    let skip = if foreign { ",skip_balance" } else { "" };
    format!("{OPTIONS}{skip}")
}

pub fn is_foreign(state: &StateFiles, pool: &str) -> bool {
    state.durable().foreign.contains(pool)
}

/// Mounts without a systemd unit (which would wait indefinitely when a disk is missing or mid-copy).
pub fn mount_directly(pool: &ManagedPool, base: &str, devices: &[String]) -> Result<(), Refusal> {
    mount_disks(&pool.name, base, devices)
}

/// Mounts the pool `name` from exactly these devices, without a mount unit.
pub fn mount_disks(name: &str, base: &str, devices: &[String]) -> Result<(), Refusal> {
    let first = devices
        .first()
        .ok_or_else(|| Refusal("missing-member", format!("no disk of {name} is left")))?;
    let options = options(base, devices);
    let path = format!("{POOL_ROOT}/{name}");
    std::fs::create_dir_all(&path).map_err(|e| Refusal("mount-failed", e.to_string()))?;
    let args = ["-t", "btrfs", "-o", &options, first, &path];
    run("mount-failed", "mount", &args).map(|_| ())
}

fn by_uuid(pool: &ManagedPool) -> String {
    format!("/dev/disk/by-uuid/{}", pool.uuid)
}

/// What `btrfs filesystem show` says about a pool. For a closed one it reads
/// every disk, so not while one of them doesn't answer.
pub fn show(pool: &ManagedPool) -> Option<String> {
    if mounted_devices(&pool.uuid).is_empty() && !super::silent::disks().is_empty() {
        return None;
    }
    super::try_run("btrfs", &["filesystem", "show", "--raw", &pool.uuid])
}

/// Mount options that name the devices to use, after `base`.
pub fn options(base: &str, devices: &[String]) -> String {
    devices
        .iter()
        .fold(base.to_owned(), |o, d| format!("{o},device={d}"))
}

/// Makes the kernel forget every btrfs device that isn't mounted, so that a
/// mount uses exactly the devices it names.
pub fn forget() -> Result<(), Refusal> {
    run("command-failed", "btrfs", &["device", "scan", "--forget"]).map(|_| ())
}

/// Mounts a mirror with all disks named; avoids mount units so silent disks never block boot or other btrfs mounts.
pub fn mount(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    mount_as(state, pool, is_foreign(state, &pool.name))
}

fn mount_as(state: &StateFiles, pool: &ManagedPool, foreign: bool) -> Result<(), Refusal> {
    if !super::mounted_at(&format!("{POOL_ROOT}/{}", pool.name)) {
        let options = options_for(foreign);
        if is_mirror(pool) {
            open_from(pool, &named(state, &pool.disks)?, &options)?;
        } else if foreign {
            let device = only_device(pool)?;
            forget()?;
            mount_directly(pool, &options, &[device])?;
        } else {
            mount_directly(pool, &options, &[by_uuid(pool)])?;
        }
    }
    super::pools::remove_unit(&pool.name)
}

/// Every connected device with the header of this file system, and its number there: 0 for one
/// that is still being copied to. The name by UUID can be that of a copy.
pub fn carriers(uuid: &str) -> Vec<(String, u64)> {
    let found: Vec<(String, u64)> = inventory::devices()
        .into_keys()
        .filter_map(|name| {
            let device = superblock(&format!("/dev/{name}"), uuid)?.device;
            Some((name, device))
        })
        .collect();
    let below = |name: &str| {
        found
            .iter()
            .any(|(upper, _)| inventory::is_below(name, upper))
    };
    found
        .iter()
        .filter(|(name, _)| !below(name))
        .map(|(name, device)| (format!("/dev/{name}"), *device))
        .collect()
}

/// Where the only disk of a pool is: the disk that is saved, whatever copies there are.
fn only_device(pool: &ManagedPool) -> Result<String, Refusal> {
    let found = carriers(&pool.uuid);
    let disks = inventory::passive();
    let saved = found.iter().find(|(device, _)| {
        let disk = super::layout::kernel_disk(device);
        disks
            .iter()
            .any(|d| Some(&d.name) == disk.as_ref() && pool.disks.contains(&d.id))
    });
    match (saved, &found[..]) {
        (Some((device, _)), _) | (None, [(device, _)]) => Ok(device.clone()),
        _ => Err(Refusal(
            "missing-member",
            format!("the disk of {} is not connected", pool.name),
        )),
    }
}

// Cancels any interrupted replace first: btrfs otherwise skips the interrupted region and marks it done.
fn open_from(pool: &ManagedPool, names: &[String], options: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let mount = || mount_directly(pool, options, names);
    if !clear_targets(pool, None) {
        forget()?;
        let Err(e) = mount() else {
            return Ok(());
        };
        // With the new disk of a copy gone, only a degraded mount works. It
        // is safe while the pool's own disks can all be read.
        if !all_own(pool, names) || super::mounted_at(&path) {
            return Err(e);
        }
        end_copy(pool, names, options).map_err(|_| e)?;
        return mount();
    }
    end_copy(pool, names, options)?;
    mount()
}

// Returns the single stale/copy-target disk that must not be read (unchecksummed files may be old on it).
fn late_disk(state: &StateFiles, pool: &ManagedPool) -> Result<Option<String>, Refusal> {
    let durable = state.durable();
    let marked = |id: &String| durable.unproven.get(id) == Some(&pool.name);
    let found = on_disks(pool);
    if pool.disks.iter().all(|id| found.contains_key(id))
        && let Some(id) =
            (pool.disks.iter()).find(|id| marked(id) && used_alone(&durable, pool, id, &found[*id]))
    {
        keep_apart(state, id)?;
        return Ok(Some(id.clone()));
    }
    // One that was emptied for a copy says nothing any more.
    if let Some(unread) = pool
        .disks
        .iter()
        .find(|id| !found.contains_key(*id) && !marked(id))
    {
        return if durable.one_copy.contains(&pool.name) {
            Err(Refusal(
                "mount-failed",
                format!("what {unread} holds can't be read"),
            ))
        } else {
            Ok(None)
        };
    }
    match stale(&found, &pool.disks, marked)[..] {
        [] => Ok(None),
        [id] if is_ours(pool, id) => Ok(Some(id.clone())),
        [id, ..] => {
            fence(state, &pool.name, Some(&format!("{OLD_DATA}:{id}")))?;
            Err(Refusal(
                "missing-member",
                format!("{id} holds older data than the pool's other disks"),
            ))
        }
    }
}

/// Whether a disk was written to after the pool went on without it. Copying the
/// pool to it would drop those changes.
fn used_alone(
    durable: &super::state::Durable,
    pool: &ManagedPool,
    id: &str,
    found: &Super,
) -> bool {
    let record = durable.away.get(id).filter(|a| a.pool == pool.name);
    let Some(away) = record.filter(|a| a.returned.is_none()) else {
        return false;
    };
    let later = || {
        let device = contents(pool, id)?;
        Some(last_change(&[device])? > away.time?)
    };
    // The pool can commit a few times before the loss is recorded, so the
    // number alone doesn't show every change.
    away.changed.is_some()
        || found.device > 0 && (found.generation > away.since || later() == Some(true))
}

fn keep_apart(state: &StateFiles, id: &str) -> Result<(), Refusal> {
    tracing::warn!(disk = id, "a returned disk has changes of its own");
    state.update_durable(|s| {
        if let Some(away) = s.away.get_mut(id) {
            away.changed = Some(id.to_owned());
        }
        Ok(())
    })
}

/// The disks of a pool's `own` that don't have everything that was saved
/// last. When it can't be told which of two is newer, only one is used: not
/// the `marked` one, otherwise either.
fn stale<'a>(
    found: &BTreeMap<String, Super>,
    own: &'a [String],
    marked: impl Fn(&String) -> bool,
) -> Vec<&'a String> {
    let newest = newest(found);
    let last = |id: &String| {
        let saved = found.get(id).filter(|s| s.device > 0)?;
        (Some(saved.generation) == newest).then_some((saved.log, saved.root))
    };
    let current = own
        .iter()
        .filter_map(|id| last(id).map(|saved| (saved.0 > 0, !marked(id), saved)))
        .max()
        .map(|(.., saved)| saved);
    own.iter()
        .filter(|id| current.is_none() || last(id) != current)
        .collect()
}

fn is_ours(pool: &ManagedPool, id: &str) -> bool {
    contents(pool, id).is_some_and(|path| {
        superblock(&path, &pool.uuid).is_some()
            || run("command-failed", "wipefs", &["-n", &path])
                .is_ok_and(|out| out.trim().is_empty())
    })
}

/// Mounts a closed mirror from the `others`, to copy to the `late` disk.
fn open_without(
    pool: &ManagedPool,
    late: &str,
    others: &[String],
    options: &str,
) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    std::fs::create_dir_all(&path).map_err(|e| Refusal("mount-failed", e.to_string()))?;
    clear_targets(pool, Some(late));
    let _ = try_run("udevadm", &["settle", "--timeout=10"]);
    forget()?;
    mount_directly(pool, &format!("degraded,{options}"), others)?;
    if live_disks(&pool.uuid).is_ok_and(|live| !live.iter().any(|id| id == late)) {
        return Ok(());
    }
    // Found by the system between the two steps.
    run("unmount-failed", "umount", &[&path])?;
    TRIED.lock().expect("tried pools").remove(&pool.name);
    Err(Refusal(
        "mount-failed",
        format!("{late} was away and can't be used yet"),
    ))
}

/// Reads the other disks of a pool completely. The disk that was away may hold
/// the only good copy of what can't be read on them.
fn read_others(pool: &ManagedPool, late: &str) -> Result<(), Refusal> {
    let mut others = BTreeMap::new();
    for id in pool.disks.iter().filter(|id| *id != late) {
        let device = device_id(pool, id)
            .ok_or_else(|| Refusal("missing-member", format!("{id} is not connected")))?;
        others.insert(device, id);
    }
    // While the disk that the mount is named after is away, btrfs finds none of
    // them by its own path.
    let path = format!("{POOL_ROOT}/{}", pool.name);
    // Files without checksums can lack what couldn't be written, and the
    // reading doesn't show that.
    let args = ["--format", "json", "device", "stats", &path];
    let stats = run("command-failed", "btrfs", &args)?;
    for (device, id) in &others {
        if write_errors(&stats, *device) != Some(0) {
            return Err(Refusal(
                "damaged-copy",
                format!("{id} of {} had write errors", pool.name),
            ));
        }
    }
    let reading = || READING.lock().expect("pools being read");
    reading().insert(pool.name.clone());
    let (ended, out) = health::capture("btrfs", &["scrub", "start", "-B", "-d", "-R", "-r", &path]);
    reading().remove(&pool.name);
    for (device, id) in others {
        match read_errors(&out, device) {
            Some(0) if ended => {}
            Some(errors) if errors > 0 => {
                return Err(Refusal(
                    "damaged-copy",
                    format!("{id} of {} has {errors} errors", pool.name),
                ));
            }
            _ => {
                return Err(Refusal(
                    "replace-failed",
                    format!("{id} of {} was not read completely", pool.name),
                ));
            }
        }
    }
    Ok(())
}

/// What a check found on one device.
fn read_errors(out: &str, device: u64) -> Option<u64> {
    const ERRORS: [&str; 6] = [
        "read_errors",
        "csum_errors",
        "verify_errors",
        "super_errors",
        "uncorrectable_errors",
        "unverified_errors",
    ];
    let out = out.split("Scrub device ").skip(1).find(|part| {
        let title = part.lines().next().unwrap_or_default();
        title.contains(&format!(" (id {device}) "))
    })?;
    let errors: Vec<u64> = out
        .lines()
        .filter_map(|line| line.trim().split_once(':'))
        .filter(|(name, _)| ERRORS.contains(name))
        .filter_map(|(_, count)| count.trim().parse().ok())
        .collect();
    let found = errors.iter().sum();
    let ended = errors.len() == ERRORS.len()
        && !["aborted", "canceled", "interrupted"]
            .iter()
            .any(|w| out.contains(w));
    (ended || found > 0).then_some(found)
}

fn write_errors(stats: &str, device: u64) -> Option<u64> {
    let stats: serde_json::Value = serde_json::from_str(stats).ok()?;
    let number = |v: &serde_json::Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
    let of =
        (stats["device-stats"].as_array()?.iter()).find(|d| number(&d["devid"]) == Some(device))?;
    Some(number(&of["write_io_errs"])? + number(&of["flush_io_errs"])?)
}

/// How far [`read_others`] is.
pub fn reading(pool: &str) -> Option<String> {
    if !READING.lock().expect("pools being read").contains(pool) {
        return None;
    }
    let path = format!("{POOL_ROOT}/{pool}");
    let status = try_run("btrfs", &["scrub", "status", &path]).unwrap_or_default();
    let done = status
        .split_once("%)")
        .and_then(|(before, _)| before.rsplit_once('('))
        .map(|(_, done)| format!(", {done}% done"));
    Some(format!("Check in progress{}", done.unwrap_or_default()))
}

/// Copies everything to a disk that was away, without reading from it.
fn renew(pool: &ManagedPool, id: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let target = contents(pool, id)
        .ok_or_else(|| Refusal("missing-member", format!("{id} is not connected")))?;
    let before = device_id(pool, id).filter(|device| *device > 0);
    let device = before
        .or_else(|| missing_device(&pool.uuid))
        .ok_or_else(|| Refusal("plan-stale", format!("btrfs still uses {id}")))?
        .to_string();
    // As long as it has the header, btrfs takes it for a disk in use.
    run("replace-failed", "wipefs", &["-a", "-t", "btrfs", &target])?;
    let args = replace_args(pool, &device, &target, &path, true)?;
    while_writable(pool, || run("replace-failed", "btrfs", &args))?;
    // It also ends without an error when it was cancelled.
    if !has_taken_over(pool, id) {
        return Err(Refusal(
            "replace-failed",
            format!("the copy to {id} was stopped"),
        ));
    }
    if try_run("btrfs", &["device", "stats", "-c", &target]).is_none() {
        return Err(Refusal(
            "replace-failed",
            format!("{id} had errors while it was copied to"),
        ));
    }
    // Saves that, as the counts from before it dropped out are kept.
    run(
        "command-failed",
        "btrfs",
        &["device", "stats", "-z", &target],
    )?;
    recheck(&pool.name);
    Ok(())
}

/// The number of the device a mounted file system misses.
fn missing_device(uuid: &str) -> Option<u64> {
    let devices = format!("/sys/fs/btrfs/{uuid}/devinfo");
    names_in(&devices)
        .into_iter()
        .find(|id| {
            std::fs::read_to_string(format!("{devices}/{id}/missing"))
                .is_ok_and(|missing| missing.trim() == "1")
        })?
        .parse()
        .ok()
}

fn all_own(pool: &ManagedPool, devices: &[String]) -> bool {
    devices
        .iter()
        .all(|path| superblock(path, &pool.uuid).is_some_and(|s| s.device > 0))
}

/// Wipes unfinished btrfs replace headers from copy targets except `keep`.
pub fn clear_targets(pool: &ManagedPool, keep: Option<&str>) -> bool {
    let targets: Vec<String> = inventory::passive()
        .into_iter()
        .map(|d| d.id)
        .filter(|id| Some(id.as_str()) != keep && device_id(pool, id) == Some(0))
        .collect();
    targets.iter().for_each(|id| clear_target(pool, id));
    !targets.is_empty()
}

fn fence(state: &StateFiles, pool: &str, reason: Option<&str>) -> Result<bool, Refusal> {
    state.update_runtime(|r| {
        let before = r.locked_pools.get(pool).cloned();
        match reason {
            Some(reason) => {
                r.locked_pools.insert(pool.to_owned(), reason.to_owned());
            }
            None if before.as_deref().is_some_and(is_fence) => {
                r.locked_pools.remove(pool);
            }
            None => {}
        }
        Ok(before != r.locked_pools.get(pool).cloned())
    })
}

pub fn check(state: &StateFiles) {
    check_all(state, false);
}

/// [`check`] before the shares and apps have started. The caller writes the
/// exports afterwards: reloading a service here would wait for it forever.
pub fn check_at_boot(state: &StateFiles) {
    let pools = state.durable().pools;
    // Some disks take a moment to appear.
    let started = Instant::now();
    let mut silent = inventory::passive();
    silent.retain(|d| super::silent::is(&d.name));
    let appeared = |pool: &ManagedPool| {
        silent.iter().any(|d| pool.disks.contains(&d.id))
            || if is_mirror(pool) {
                pool.disks.iter().all(|id| by_id(id).is_some())
            } else {
                Path::new(&by_uuid(pool)).exists()
            }
    };
    while !pools
        .iter()
        .filter(|p| p.kind == PoolKind::Btrfs && !p.encrypted)
        .all(appeared)
        && started.elapsed() < Duration::from_secs(30)
    {
        std::thread::sleep(Duration::from_secs(1));
    }
    check_all(state, true);
    for pool in pools.iter().filter(|p| p.kind == PoolKind::Btrfs) {
        start_binds(&pool.name);
    }
}

fn check_all(state: &StateFiles, boot: bool) {
    for pool in state.durable().pools {
        if pool.kind != PoolKind::Btrfs {
            continue;
        }
        if health::pool_busy(&pool.name) {
            // A check or a copy can take days.
            if is_mirror(&pool)
                && !is_read_only(state, &pool)
                && let Err(e) = notice_dropped(state, &pool, &mounted_devices(&pool.uuid))
            {
                tracing::warn!(pool = pool.name, %e, "which disks are in use");
            }
            continue;
        }
        // Closing the one before can take a while, and this one may be gone.
        let Some(pool) = state
            .durable()
            .pools
            .into_iter()
            .find(|p| p.name == pool.name)
        else {
            continue;
        };
        if let Err(e) = check_pool(state, &pool, boot) {
            tracing::warn!(pool = pool.name, %e, "a pool could not be checked or opened");
        }
    }
}

/// Notes a disk that dropped out of an open mirror. The kernel goes on writing
/// to the others, and doesn't use it again when it is back.
fn notice_dropped(
    state: &StateFiles,
    pool: &ManagedPool,
    devices: &[String],
) -> Result<(), Refusal> {
    if devices.iter().all(|d| is_connected(d)) {
        return Ok(());
    }
    let connected = inventory::passive();
    let live = live_disks(&pool.uuid)?;
    let gone = pool
        .disks
        .iter()
        .any(|id| !live.contains(id) && !connected.iter().any(|d| d.id == *id));
    if note_dropped(state, pool)? || gone {
        copy_again(&pool.name);
    }
    Ok(())
}

fn check_pool(state: &StateFiles, pool: &ManagedPool, boot: bool) -> Result<(), Refusal> {
    let devices = mounted_devices(&pool.uuid);
    if devices.is_empty() {
        // The same names can belong to other disks next time.
        CHECKED.lock().expect("checked pools").remove(&pool.name);
        return if !pool.encrypted {
            reopen(state, pool, boot)
        } else if !boot && was_pulled(state, pool) && pool.tpm_auto_unlock {
            unlock_returned(state, pool)
        } else {
            Ok(())
        };
    }
    if is_read_only(state, pool) {
        return Ok(());
    }
    if pool.encrypted && is_pulled(pool) {
        let key = format!("{}/unlock", pool.name);
        if !health::claim(&key) {
            return Ok(());
        }
        let closed = close(state, pool, PULLED, boot);
        health::release(&key);
        return closed;
    }
    if !is_mirror(pool) {
        // Open again after its disk was pulled out.
        let stopped = state.durable().stopped.contains_key(&pool.name);
        if !pool.encrypted || !(stopped || was_pulled(state, pool)) {
            return Ok(());
        }
        let reason = match verdict(state, pool) {
            Ok(Verdict::Old) => WRONG_DISK,
            Ok(Verdict::Unknown) => UNKNOWN_DISK,
            // A disk without a serial number was found by its LUKS header.
            Err(e) if e.0 != "disk-no-identity" => return Err(e),
            _ => return release(state, pool, boot),
        };
        return close(state, pool, reason, boot);
    }
    let recorded = state.durable().one_copy.contains(&pool.name);
    notice_dropped(state, pool, &devices)?;
    let known = CHECKED.lock().expect("checked pools").get(&pool.name) == Some(&devices);
    if known {
        if !boot && recorded {
            copy_later(state, pool);
        }
        return Ok(());
    }
    match verdict(state, pool) {
        Ok(Verdict::Own | Verdict::Grown(_)) => settle(state, pool, boot),
        Ok(found) => {
            tracing::error!(
                pool = pool.name,
                ?devices,
                "mounted with a disk that isn't the pool's"
            );
            let reason = if found == Verdict::Old {
                WRONG_DISK
            } else {
                UNKNOWN_DISK
            };
            close(state, pool, reason, boot)?;
            if pool.encrypted {
                return Ok(());
            }
            reopen(state, pool, boot)
        }
        Err(e) if e.0 == "disk-no-identity" => {
            // Said once: nothing changes until the disks do.
            CHECKED
                .lock()
                .expect("checked pools")
                .insert(pool.name.clone(), devices);
            Err(e)
        }
        Err(e) => Err(e),
    }
}

fn was_pulled(state: &StateFiles, pool: &ManagedPool) -> bool {
    let locked = state.runtime().locked_pools;
    locked
        .get(&pool.name)
        .is_some_and(|reason| reason.starts_with(PULLED))
}

/// Unlocks a pool by itself once its disks are back, as at start-up. If that is
/// refused, it waits for its key.
fn unlock_returned(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let back = |m: &LuksMember| Path::new(&m.by_id).exists();
    let key = format!("{}/unlock", pool.name);
    if !pool.luks_members.iter().all(back) || !health::claim(&key) {
        return Ok(());
    }
    let opened = pool_crypto::unlock_btrfs_pool_tpm(state, pool);
    health::release(&key);
    if let Err(e) = opened {
        // Once it is mounted, the next check releases it.
        if was_pulled(state, pool)
            && ![MISSING, "disk-in-use"].contains(&e.0)
            && mounted_devices(&pool.uuid).is_empty()
        {
            fence(state, &pool.name, Some(e.0))?;
        }
        return Err(e);
    }
    check_pool(state, pool, false)
}

fn settle(state: &StateFiles, pool: &ManagedPool, boot: bool) -> Result<(), Refusal> {
    let live = live_disks(&pool.uuid)?;
    let path = format!("{POOL_ROOT}/{}", pool.name);
    for (new, old) in replacements(state, &pool.name) {
        if !live.contains(&new) {
            continue;
        }
        answers(&new)?;
        if live.contains(&old) || !has_taken_over(pool, &new) {
            // The next check sees the pool without it.
            return cancel(&path);
        }
        finish(state, pool, &old, &new, boot)?;
        return Ok(());
    }
    let durable = state.durable();
    for id in live.iter().filter(|id| durable.unproven.contains_key(*id)) {
        answers(id)?;
        if device_id(pool, id) == Some(0) {
            // It was being brought up to date, and nothing waits for that now.
            return cancel(&path);
        }
    }
    let complete = pool.disks.iter().all(|d| live.contains(d));
    let fenced = state.runtime().locked_pools.get(&pool.name).cloned();
    if fenced.as_deref() == Some(REBUILDING) && !complete {
        // The replacement it was opened for is over.
        return close(state, pool, REBUILDING, boot).and_then(|()| rebuild_over(state, pool));
    }
    if pool.encrypted {
        // The new disk of a replacement that was stopped.
        close_mappers(pool, &pool.luks_members);
    } else if complete {
        mount(state, pool)?;
    }
    release(state, pool, boot)?;
    if !boot && state.durable().one_copy.contains(&pool.name) {
        copy_later(state, pool);
    }
    CHECKED
        .lock()
        .expect("checked pools")
        .insert(pool.name.clone(), mounted_devices(&pool.uuid));
    if !super::mounted_at(&path) {
        return Err(Refusal(
            "command-failed",
            format!("{path} is not mounted, though its file system is in use"),
        ));
    }
    Ok(())
}

fn release(state: &StateFiles, pool: &ManagedPool, boot: bool) -> Result<(), Refusal> {
    let pulled = was_pulled(state, pool);
    let mut changed = fence(state, &pool.name, None)?;
    if pool.encrypted {
        // Open, so it is unlocked too.
        changed |= state.update_runtime(|r| Ok(r.locked_pools.remove(&pool.name).is_some()))?;
    }
    let stopped = state.durable().stopped.remove(&pool.name);
    if changed || stopped.is_some() {
        start_binds(&pool.name);
    }
    if boot {
        return Ok(());
    }
    if changed && let Err(e) = super::shares::sync_runtime_exports(state) {
        if pulled {
            // The next check tries again.
            fence(state, &pool.name, Some(PULLED))?;
        }
        return Err(e);
    }
    let Some(stopped) = stopped else {
        return Ok(());
    };
    if stopped.docker {
        let _ = try_run("systemctl", &["start", "docker.socket", "docker.service"]);
    }
    for id in &stopped.containers {
        if let Err(e) = run("command-failed", "docker", &["start", id]) {
            tracing::warn!(%e, "an app did not start again");
        }
    }
    for vm in &stopped.vms {
        if let Err(e) = crate::vms::virsh("command-failed", &["start", vm]) {
            tracing::warn!(%e, "a VM did not start again");
        }
    }
    state.update_durable(|s| {
        s.stopped.remove(&pool.name);
        Ok(())
    })
}

/// Re-triggers udev for disks whose persistent links were dropped after a timeout so systemd stops waiting on them.
pub fn announce(disk: &str) {
    for name in super::silent::parts(disk) {
        let record = super::silent::udev_record(&name);
        let mut names = record
            .lines()
            .filter_map(|l| l.strip_prefix("S:disk/by-id/"));
        let lost = names.any(|n| !Path::new("/dev/disk/by-id").join(n).exists());
        if record.is_empty() || lost {
            let device = format!("/dev/{name}");
            let _ = try_run("udevadm", &["trigger", "--action=change", &device]);
        }
    }
}

fn reopen(state: &StateFiles, pool: &ManagedPool, boot: bool) -> Result<(), Refusal> {
    // A disk's lasting name appears a moment after the disk.
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    let present = inventory::passive();
    // A disk that doesn't answer can keep the list away. It could be this
    // pool's, and mounting would wait for it.
    if present.is_empty() {
        return Ok(());
    }
    let silent = super::silent::disks();
    for disk in present.iter().filter(|d| !silent.contains(&d.name)) {
        announce(&disk.name);
    }
    let connected: BTreeSet<String> = present
        .iter()
        .filter(|d| links.contains_key(&d.name) && !silent.contains(&d.name))
        .map(|d| d.id.clone())
        .collect();
    let connected_now = connected.clone();
    let mut disks = pool.disks.clone();
    let mut done = None;
    for (new, old) in replacements(state, &pool.name) {
        if connected.contains(&new) && has_taken_over(pool, &new) {
            disks.retain(|d| *d != old);
            disks.push(new.clone());
            done = Some((new, old));
            break;
        }
    }
    let ready = if is_mirror(pool) {
        disks.iter().all(|d| connected.contains(d))
    } else {
        Path::new(&by_uuid(pool)).exists()
    };
    let waits = present
        .iter()
        .any(|d| disks.contains(&d.id) && silent.contains(&d.name));
    if TRIED
        .lock()
        .expect("tried pools")
        .insert(pool.name.clone(), connected.clone())
        == Some(connected)
        || waits
    {
        return Ok(());
    }
    if done.is_none() {
        let fenced = state.runtime().locked_pools.get(&pool.name).cloned();
        if let Some(other) = other_disks(pool, &state.durable().replaced_disks) {
            let reason = format!("{OTHER_DISKS}:{}", other.join(","));
            fence(state, &pool.name, Some(&reason))?;
            return Ok(());
        }
        // One that was away is known, and brought up to date afterwards.
        let away = state.durable().one_copy.contains(&pool.name);
        if !away && let Some(old) = behind(&on_disks(pool), &pool.disks) {
            fence(state, &pool.name, Some(&format!("{OLD_DATA}:{old}")))?;
            return Ok(());
        }
        if fenced.is_some_and(|f| f.starts_with(OTHER_DISKS) || f.starts_with(OLD_DATA)) {
            fence(state, &pool.name, None)?;
        }
    }
    if !ready {
        if !is_mirror(pool) {
            // The name of its file system can appear after those of its disks.
            TRIED.lock().expect("tried pools").remove(&pool.name);
        }
        return Ok(());
    }
    if !is_mirror(pool) {
        mount(state, pool)?;
        start_binds(&pool.name);
        return if boot {
            Ok(())
        } else {
            super::shares::sync_runtime_exports(state)
        };
    }
    for (id, of) in state.durable().replaced_disks {
        if of == pool.name && connected_now.contains(&id) && !disks.contains(&id) {
            clear_target(pool, &id);
        }
    }
    let names = match named(state, &disks) {
        Ok(names) => names,
        Err(e) => {
            // The names appear a moment after the disks.
            TRIED.lock().expect("tried pools").remove(&pool.name);
            return Err(e);
        }
    };
    if let Some((new, old)) = &done
        && !stale(&on_disks(pool), &disks, |_| false).is_empty()
    {
        // Saved first, so that the disks are compared as always.
        let now = taken_over(state, pool, old, new)?;
        TRIED.lock().expect("tried pools").remove(&pool.name);
        return reopen(state, &now, boot);
    }
    let late = match done {
        None => late_disk(state, pool)?,
        Some(_) => None,
    };
    let options = options_for(is_foreign(state, &pool.name));
    if let Some(late) = &late {
        note_away(state, pool, std::slice::from_ref(late))?;
        let others: Vec<String> = disks
            .iter()
            .zip(names)
            .filter(|(id, _)| *id != late)
            .map(|(_, name)| name)
            .collect();
        open_without(pool, late, &others, &options)?;
    } else {
        open_from(pool, &names, &options)?;
    }
    if let Some((new, old)) = done {
        return finish(state, pool, &old, &new, boot);
    }
    let settled = match verdict(state, pool) {
        Ok(Verdict::Own | Verdict::Grown(_)) => settle(state, pool, boot),
        Ok(Verdict::Old) => return close(state, pool, WRONG_DISK, boot),
        Ok(Verdict::Unknown) => return close(state, pool, UNKNOWN_DISK, boot),
        Err(e) => Err(e),
    };
    // The pool is open, whatever a disk that doesn't answer leaves to do. Only
    // one that stays locked gets the rest when it is released.
    if let Err(e) = &settled
        && (e.0 != NO_ANSWER || state.runtime().locked_pools.contains_key(&pool.name))
    {
        return settled;
    }
    start_binds(&pool.name);
    if !boot {
        super::shares::sync_runtime_exports(state)?;
    }
    settled
}

/// The reason a pool that stayed locked was closed for, if it is old data.
pub fn old_data(state: &StateFiles, pool: &str) -> Option<String> {
    let reason = state.runtime().locked_pools.remove(pool)?;
    reason.starts_with(OLD_DATA).then_some(reason)
}

/// Unlocks an encrypted pool's disks with `open` and mounts it from exactly
/// those. Continues or finishes a replacement that was cut short.
pub fn open_encrypted(
    state: &StateFiles,
    pool: &ManagedPool,
    open: &dyn Fn(&LuksMember) -> Result<(), Refusal>,
    boot: bool,
) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    if super::mounted_at(&path) {
        if is_read_only(state, pool) {
            return Err(Refusal(
                "pool-read-only",
                format!("{} is open read-only. Close it first", pool.name),
            ));
        }
        // The key is checked all the same.
        let member = pool
            .luks_members
            .iter()
            .find(|m| pool_crypto::is_open(m) && Path::new(&m.by_id).exists());
        if !is_pulled(pool) {
            return member.map_or(Ok(()), open);
        }
        let member = member
            .ok_or_else(|| Refusal(MISSING, format!("the disks of {} are missing", pool.name)))?;
        open(member)?;
        close(state, pool, PULLED, boot)?;
    }
    if pool.luks_members.is_empty() {
        return Err(Refusal("missing-member", "no LUKS members recorded".into()));
    }
    let mut opened = PendingMappings::default();
    let mut own = pool.clone();
    let mut done = None;
    let mut interrupted = false;
    let unfinished = replacements(state, &pool.name);
    for (new, old) in &unfinished {
        let Some(member) = member_of(state, new) else {
            continue;
        };
        if opened.attach(&member, open).is_err() {
            continue;
        }
        match device_id(pool, new) {
            Some(0) => {
                clear_target(pool, new);
                interrupted = true;
            }
            Some(_) => {
                take_member(&mut own, old, member);
                super::replace::replace_member_id(&mut own.disks, old, new);
                done = Some((new, old));
                break;
            }
            None => {}
        }
    }
    let mut attached = Ok(());
    for member in &own.luks_members {
        match opened.attach(member, open) {
            Err(e) if e.0 == "missing-member" => attached = Err(e),
            other => other?,
        }
    }
    if let Some((new, old)) = done
        && !stale(&on_disks(pool), &own.disks, |_| false).is_empty()
    {
        // Saved first, so that the disks are compared as always.
        let now = taken_over(state, pool, old, new)?;
        drop(opened);
        return open_encrypted(state, &now, open, boot);
    }
    if is_mirror(pool) && done.is_none() {
        // One that was away is known, and brought up to date afterwards.
        let away = state.durable().one_copy.contains(&pool.name);
        let mut stale = behind(&on_disks(pool), &pool.disks);
        if away {
            stale = None;
        }
        if attached.is_err() || stale.is_some() {
            // The list can be from before a disk was replaced.
            if !boot && let Some(newest) = newest_members(state, pool, &mut opened, open) {
                own.luks_members = newest;
                let now: Vec<String> = own.luks_members.iter().map(|m| m.id.clone()).collect();
                state.update_durable(|s| {
                    take_disks(&mut own, s, &now);
                    Ok(())
                })?;
                attached = Ok(());
            } else if attached.is_ok()
                && let Some(old) = stale
            {
                fence(state, &pool.name, Some(&format!("{OLD_DATA}:{old}")))?;
                return Err(Refusal(
                    "missing-member",
                    format!("{old} holds older data than the pool's other disks"),
                ));
            }
        }
    }
    attached?;
    close_mappers(pool, &own.luks_members);
    std::fs::create_dir_all(&path).map_err(|e| Refusal("mount-failed", e.to_string()))?;
    let late = match done {
        None if is_mirror(pool) => late_disk(state, &own)?,
        _ => None,
    };
    let devices: Vec<String> = own
        .luks_members
        .iter()
        .filter(|m| late.as_ref() != Some(&m.id))
        .map(|m| format!("/dev/mapper/{}", m.mapper))
        .collect();
    let options = options_for(is_foreign(state, &pool.name));
    // As in `open_from`: an interrupted copy never goes on.
    if interrupted {
        end_copy(pool, &devices, &options)?;
    }
    if let Some(late) = &late {
        note_away(state, &own, std::slice::from_ref(late))?;
        open_without(pool, late, &devices, &options)?;
    } else {
        forget()?;
    }
    if late.is_none()
        && let Err(e) = mount_directly(pool, &options, &devices)
    {
        if done.is_some() || interrupted || unfinished.is_empty() || !all_own(pool, &devices) {
            return Err(e);
        }
        end_copy(pool, &devices, &options).map_err(|_| e)?;
        mount_directly(pool, &options, &devices)?;
    }
    opened.0.clear();
    if let Some((new, old)) = done {
        return finish(state, pool, old, new, boot);
    }
    let wrong = match verdict(state, &own)? {
        Verdict::Own | Verdict::Grown(_) => {
            start_binds(&pool.name);
            return Ok(());
        }
        Verdict::Old => WRONG_DISK,
        Verdict::Unknown => UNKNOWN_DISK,
    };
    close(state, &own, wrong, boot)?;
    Err(Refusal(
        "mount-failed",
        format!("{} opened with a disk that isn't part of it", pool.name),
    ))
}

fn newest_members(
    state: &StateFiles,
    pool: &ManagedPool,
    opened: &mut PendingMappings,
    open: &dyn Fn(&LuksMember) -> Result<(), Refusal>,
) -> Option<Vec<LuksMember>> {
    let durable = state.durable();
    let links = inventory::by_id_links(Path::new("/dev/disk/by-id"));
    let mut members = pool.luks_members.clone();
    for disk in inventory::answering() {
        if durable.pools.iter().any(|p| p.disks.contains(&disk.id))
            || durable.replaced_disks.get(&disk.id) == Some(&pool.name)
        {
            continue;
        }
        let Some(by_id) = links.get(&disk.name) else {
            continue;
        };
        let Some(luks_uuid) = try_run("cryptsetup", &["luksUUID", by_id]) else {
            continue;
        };
        let luks_uuid = luks_uuid.trim().to_owned();
        let member = LuksMember {
            id: disk.id,
            by_id: by_id.clone(),
            mapper: pool_crypto::mapper_name(&pool.name, &luks_uuid),
            luks_uuid,
        };
        if opened.attach(&member, open).is_ok() {
            members.retain(|m| m.luks_uuid != member.luks_uuid);
            members.push(member);
        }
    }
    let disks = other_disks(pool, &durable.replaced_disks)?;
    disks
        .iter()
        .map(|id| members.iter().find(|m| m.id == *id).cloned())
        .collect()
}

pub fn is_read_only(state: &StateFiles, pool: &ManagedPool) -> bool {
    state
        .runtime()
        .locked_pools
        .get(&pool.name)
        .map(String::as_str)
        == Some(READ_ONLY)
}

/// Whether what is left of a mirror with a missing disk may be an older state,
/// because one of the disks that are left was away or failed before.
pub fn may_be_older(
    durable: &super::state::Durable,
    pool: &ManagedPool,
    connected: impl Fn(&String) -> bool,
) -> bool {
    let missing = pool.disks.iter().any(|id| !connected(id));
    let known = durable.unproven_disk(pool).is_some();
    let one_left = durable.unproven_disks(pool).any(connected);
    missing && (one_left || !known && durable.one_copy.contains(&pool.name))
}

fn last_change(devices: &[String]) -> Option<i64> {
    let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", "root"];
    args.extend(devices.iter().map(String::as_str));
    latest_change(&try_run("btrfs", &args)?)
}

fn latest_change(trees: &str) -> Option<i64> {
    trees
        .lines()
        .filter_map(|line| line.trim().strip_prefix("ctime "))
        .filter_map(|time| time.split(['.', ' ']).next()?.parse().ok())
        .max()
        .filter(|time| *time > 0)
}

fn left(state: &StateFiles, pool: &ManagedPool) -> Result<Vec<String>, Refusal> {
    let name = &pool.name;
    if !is_mirror(pool) {
        return Err(Refusal(
            "pool-unsupported",
            format!("{name} isn't a Btrfs mirror"),
        ));
    }
    if super::mounted_at(&format!("{POOL_ROOT}/{name}")) || !mounted_devices(&pool.uuid).is_empty()
    {
        return Err(Refusal("plan-stale", format!("{name} is open")));
    }
    let left: Vec<String> = pool
        .disks
        .iter()
        .filter(|d| by_id(d).is_some())
        .cloned()
        .collect();
    if left.is_empty() {
        return Err(Refusal(
            "missing-member",
            format!("no disk of {name} is connected"),
        ));
    }
    if left.len() == pool.disks.len() {
        return Err(Refusal(
            "plan-stale",
            format!("all disks of {name} are connected"),
        ));
    }
    let locked = state.runtime().locked_pools;
    let old = locked
        .get(name)
        .and_then(|r| r.strip_prefix(OLD_DATA)?.strip_prefix(':'));
    if let Some(old) = old.filter(|old| left.iter().any(|d| d == old)) {
        return Err(Refusal(
            "old-data",
            format!("{old} holds older data than the missing disk. Connect the missing disk"),
        ));
    }
    Ok(left)
}

/// Opens a degraded mirror read-only without replaying the log or writing to remaining disks.
pub fn open_read_only(
    state: &StateFiles,
    pool: &ManagedPool,
    secret: Option<&LockedString>,
) -> Result<(), Refusal> {
    if pool.kind == PoolKind::Zfs {
        return zfs_older::open_read_only(state, pool, secret);
    }
    let key = format!("{}/unlock", pool.name);
    if health::pool_busy(&pool.name) || !health::claim(&key) {
        return Err(Refusal(
            "operation-running",
            format!("{} is busy", pool.name),
        ));
    }
    // One that is open by now stays as it is.
    let left = match left(state, pool) {
        Ok(left) => left,
        Err(e) => {
            health::release(&key);
            return Err(e);
        }
    };
    let before = state.runtime().locked_pools.remove(&pool.name);
    let opened = mount_read_only(state, pool, &left, secret);
    if opened.is_err() {
        if !mounted_devices(&pool.uuid).is_empty() {
            unmount(&format!("{POOL_ROOT}/{}", pool.name));
        }
        close_mappers(pool, &[]);
        let _ = state.update_runtime(|r| {
            r.locked_pools.remove(&pool.name);
            r.locked_pools
                .extend(before.map(|reason| (pool.name.clone(), reason)));
            Ok(())
        });
    }
    health::release(&key);
    opened?;
    super::shares::sync_runtime_exports(state)
}

fn mount_read_only(
    state: &StateFiles,
    pool: &ManagedPool,
    left: &[String],
    secret: Option<&LockedString>,
) -> Result<(), Refusal> {
    let devices = match secret {
        Some(secret) => super::replace::unlock(pool, left, secret)?,
        None if pool.encrypted => {
            return Err(Refusal(
                "manual-unlock-required",
                format!("{} is encrypted and needs its key", pool.name),
            ));
        }
        None => named(state, left)?,
    };
    let path = format!("{POOL_ROOT}/{}", pool.name);
    std::fs::create_dir_all(&path).map_err(|e| Refusal("mount-failed", e.to_string()))?;
    let changed = last_change(&devices);
    state.update_runtime(|r| {
        r.last_change.remove(&pool.name);
        r.last_change
            .extend(changed.map(|time| (pool.name.clone(), time)));
        Ok(())
    })?;
    fence(state, &pool.name, Some(READ_ONLY))?;
    forget()?;
    mount_directly(pool, "ro,degraded,rescue=nologreplay,noatime", &devices)?;
    if live_disks(&pool.uuid)?.iter().any(|d| !left.contains(d)) {
        return Err(Refusal(
            "mount-failed",
            format!("{} opened with a disk that isn't part of it", pool.name),
        ));
    }
    Ok(())
}

/// Closes a pool that is open read-only. An encrypted one is locked then.
pub fn close_read_only(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    if !is_read_only(state, pool) {
        return Ok(());
    }
    if let Err(e) = close(state, pool, REBUILDING, false) {
        fence(state, &pool.name, Some(READ_ONLY))?;
        super::shares::sync_runtime_exports(state)?;
        return Err(e);
    }
    rebuild_over(state, pool)
}

/// `pool-open-read-only`: `{pool}`. For a mirror with a missing disk. One
/// that is encrypted is opened with its key, through `pool-unlock`.
pub struct OpenReadOnly {
    pub state: StateFiles,
}

impl Provider for OpenReadOnly {
    fn name(&self) -> &'static str {
        "pool-open-read-only"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = recorded(&self.state, params)?;
        if pool.kind == PoolKind::Zfs {
            return zfs_older::plan_read_only(&self.state, &pool);
        }
        let left = left(&self.state, &pool)?;
        let older = may_be_older(&self.state.durable_checked()?, &pool, |id| {
            left.contains(id)
        });
        let devices = named(&self.state, &left)?;
        let changed = (older && !pool.encrypted)
            .then(|| last_change(&devices))
            .flatten();
        Ok(json!({
            "pool": pool.name,
            "readOnly": "open",
            "older": older,
            "lastChange": changed,
            "stepIds": ["open-read-only"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        in_background(move || {
            progress("open-read-only");
            open_read_only(&state, &recorded(&state, &plan)?, None)?;
            Ok(json!({ "pool": plan["pool"] }))
        })
    }
}

/// `pool-close-read-only`: `{pool}`. It opens normally afterwards when all of
/// its disks are connected; an encrypted one has to be unlocked.
pub struct CloseReadOnly {
    pub state: StateFiles,
}

impl Provider for CloseReadOnly {
    fn name(&self) -> &'static str {
        "pool-close-read-only"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = recorded(&self.state, params)?;
        if pool.kind == PoolKind::Array {
            return Err(Refusal(
                "pool-unsupported",
                format!(
                    "{} opens normally when the server restarts with all its disks",
                    pool.name
                ),
            ));
        }
        if !is_read_only(&self.state, &pool) {
            return Err(Refusal(
                "plan-stale",
                format!("{} isn't open read-only", pool.name),
            ));
        }
        Ok(json!({ "pool": pool.name, "readOnly": "close", "stepIds": ["close-read-only"] }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        in_background(move || {
            progress("close-read-only");
            let pool = recorded(&state, &plan)?;
            if pool.kind == PoolKind::Zfs {
                zfs_older::close_read_only(&state, &pool)?;
                return Ok(json!({ "pool": pool.name }));
            }
            let key = format!("{}/unlock", pool.name);
            if health::pool_busy(&pool.name) || !health::claim(&key) {
                return Err(Refusal(
                    "operation-running",
                    format!("{} is busy", pool.name),
                ));
            }
            let closed = close_read_only(&state, &pool).and_then(|()| {
                if pool.encrypted {
                    return Ok(());
                }
                reopen(&state, &pool, false)?;
                if pool.disks.iter().all(|d| by_id(d).is_some())
                    && mounted_devices(&pool.uuid).is_empty()
                {
                    return Err(Refusal(
                        "mount-failed",
                        format!("{} did not open", pool.name),
                    ));
                }
                Ok(())
            });
            health::release(&key);
            closed?;
            Ok(json!({ "pool": pool.name }))
        })
    }
}

fn recorded(state: &StateFiles, params: &Value) -> Result<ManagedPool, Refusal> {
    let name = super::param_str(params, "pool")?;
    state
        .durable_checked()?
        .pools
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.into()))
}

fn in_background(work: impl FnOnce() -> Result<Value, Refusal> + Send + 'static) -> RunFuture {
    Box::pin(async move {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
    })
}

/// Fences a pool that is about to be opened with a disk missing, only to
/// replace it. New data would have one copy, so nothing may use it.
pub fn open_for_rebuild(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    state.update_durable(|s| {
        s.one_copy.insert(pool.name.clone());
        Ok(())
    })?;
    fence(state, &pool.name, Some(REBUILDING))?;
    super::shares::sync_runtime_exports(state)
}

/// Closes the shares of an array, stops what uses it and unmounts it, so that
/// a disk can be replaced. When something still uses it, everything is started
/// again.
pub fn close_array(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let places = || -> Vec<String> {
        let table = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        table
            .lines()
            .filter_map(|line| {
                let (mount, source) = line.split_once(" - ")?;
                let mut source = source.split(' ');
                let ours =
                    source.next() == Some("fuse.mergerfs") && source.next() == Some(&pool.name);
                let place = mount.split(' ').nth(4)?.replace("\\040", " ");
                ours.then_some(place)
            })
            .collect()
    };
    let read_only = is_read_only(state, pool);
    fence(state, &pool.name, Some(REBUILDING))?;
    let close = || -> Result<(), Refusal> {
        super::shares::sync_runtime_exports(state)?;
        stop_users(state, &pool.name, &places())?;
        for _ in 0..20 {
            let mut left = places();
            if left.is_empty() {
                return match read_only {
                    true => super::array::make_writable(pool),
                    false => Ok(()),
                };
            }
            // The pool's own folder goes last.
            left.sort_by_key(|p| p == &path);
            left.iter().for_each(|p| unmount(p));
            std::thread::sleep(Duration::from_millis(500));
        }
        let users = holders(&pool.uuid, &places()).join(", ");
        Err(Refusal(
            "disk-in-use",
            format!(
                "{} is still in use by {users}, so the disk was not replaced",
                pool.name
            ),
        ))
    };
    let closed = close();
    // It may be gone already while another place of it is still in use. What was
    // stopped must not start on the empty folder.
    let open = || -> Result<(), Refusal> {
        if !places().contains(&path) {
            let unit = super::array::unit_name(&path)?;
            run("mount-failed", "systemctl", &["start", &unit])?;
        }
        open_array(state, pool)?;
        if read_only {
            fence(state, &pool.name, Some(READ_ONLY))?;
            super::shares::sync_runtime_exports(state)?;
        }
        Ok(())
    };
    if closed.is_err()
        && let Err(e) = open()
    {
        tracing::error!(pool = pool.name, %e, "an array that stays in use did not open again");
    }
    closed
}

pub fn open_array(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    release(state, pool, false)
}

/// Ends the closing of an array whose replacement is over but didn't end well:
/// it is closed because it isn't mounted.
pub fn array_not_rebuilt(state: &StateFiles, pool: &str) -> Result<(), Refusal> {
    if state.runtime().locked_pools.get(pool).map(String::as_str) == Some(REBUILDING) {
        fence(state, pool, None)?;
    }
    Ok(())
}

/// Closes a pool that was opened for a replacement which failed.
pub fn close_after_rebuild(state: &StateFiles, pool: &ManagedPool) {
    if !mounted_devices(&pool.uuid).is_empty()
        && let Err(e) = close(state, pool, REBUILDING, false)
    {
        tracing::error!(pool = pool.name, %e, "still open with a disk missing");
        return;
    }
    close_mappers(pool, &[]);
    if let Err(e) = rebuild_over(state, pool) {
        tracing::error!(pool = pool.name, %e, "fence");
    }
}

/// Lifts the fence of a rebuild. An encrypted pool stays locked.
fn rebuild_over(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let complete = pool
        .luks_members
        .iter()
        .all(|m| Path::new(&m.by_id).exists());
    let locked = if complete { LOCKED } else { MISSING };
    let reason = pool.encrypted.then_some(locked);
    fence(state, &pool.name, reason).map(|_| ())
}

/// Ends all attempts to replace `old` with a disk other than `new`. Those
/// disks stay erasable.
pub fn end_attempts(
    state: &StateFiles,
    pool: &ManagedPool,
    old: &str,
    new: &str,
) -> Result<(), Refusal> {
    let tried = state.update_durable(|s| {
        let tried: Vec<(String, Option<LuksMember>)> = s
            .replacements
            .iter()
            .filter(|(id, r)| *id != new && r.pool == pool.name && r.old == old)
            .map(|(id, r)| (id.clone(), r.member.clone()))
            .collect();
        for (id, _) in &tried {
            s.replacements.remove(id);
            s.replaced_disks.insert(id.clone(), pool.name.clone());
        }
        Ok(tried)
    })?;
    for (id, member) in tried {
        clear_target(pool, &id);
        if let Some(member) = member {
            close_mapper(&member.mapper);
        }
    }
    Ok(())
}

fn end_copy(pool: &ManagedPool, names: &[String], options: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    forget()?;
    mount_directly(pool, &format!("degraded,{options}"), names)?;
    let ended = cancel(&path);
    run("unmount-failed", "umount", &[&path])?;
    ended
}

/// Cancels a copy, and makes sure that none is left to go on later.
pub fn cancel(path: &str) -> Result<(), Refusal> {
    let _ = try_run("btrfs", &["replace", "cancel", path]);
    let status = run(
        "replace-failed",
        "btrfs",
        &["replace", "status", "-1", path],
    )?;
    if copy_left(&status) {
        return Err(Refusal(
            "replace-failed",
            format!("an earlier copy could not be ended: {}", status.trim()),
        ));
    }
    Ok(())
}

fn copy_left(status: &str) -> bool {
    status.contains("% done") || status.contains(" suspended on ")
}

// Wipes unfinished btrfs replace header so btrfs does not refuse to mount the pool's own disks.
fn clear_target(pool: &ManagedPool, disk: &str) {
    if device_id(pool, disk) != Some(0) {
        return;
    }
    if let Some(path) = contents(pool, disk)
        && let Err(e) = run("command-failed", "wipefs", &["-a", "-t", "btrfs", &path])
    {
        tracing::warn!(pool = pool.name, %e, "an unfinished copy");
    }
}

/// Records that the new disk took the old one's place, and opens the pool to
/// everything again. Done before the last clean-up, which can fail.
pub fn finish(
    state: &StateFiles,
    pool: &ManagedPool,
    old: &str,
    new: &str,
    boot: bool,
) -> Result<(), Refusal> {
    let now = taken_over(state, pool, old, new)?;
    if pool.encrypted {
        close_mappers(&now, &now.luks_members);
    } else {
        mount(state, &now)?;
    }
    release(state, &now, boot)
}

fn taken_over(
    state: &StateFiles,
    pool: &ManagedPool,
    old: &str,
    new: &str,
) -> Result<ManagedPool, Refusal> {
    end_attempts(state, pool, old, new)?;
    let mut now = pool.clone();
    super::replace::replace_member_id(&mut now.disks, old, new);
    if let Some(member) = member_of(state, new) {
        take_member(&mut now, old, member);
    }
    state.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool.name) {
            p.disks = now.disks.clone();
            p.luks_members = now.luks_members.clone();
        }
        s.replacements.remove(new);
        s.replaced_disks.remove(new);
        s.replaced_disks.insert(old.to_owned(), pool.name.clone());
        s.unproven.remove(old);
        s.one_copy.insert(pool.name.clone());
        Ok(())
    })?;
    copy_again(&pool.name);
    CHECKED.lock().expect("checked pools").remove(&pool.name);
    Ok(now)
}

fn member_of(state: &StateFiles, new: &str) -> Option<LuksMember> {
    state.durable().replacements.remove(new)?.member
}

fn take_member(pool: &mut ManagedPool, old: &str, new: LuksMember) {
    pool.luks_members.retain(|m| m.id != old && m.id != new.id);
    pool.luks_members.push(new);
}

/// Runs `work` and cancels btrfs replace if write errors appear on the target (btrfs otherwise marks it finished).
pub fn while_writable<T>(pool: &ManagedPool, work: impl FnOnce() -> T) -> T {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    // The new disk has the number 0 until it takes over.
    let errors = format!("/sys/fs/btrfs/{}/devinfo/0/error_stats", pool.uuid);
    let (done, wait) = mpsc::channel::<()>();
    std::thread::scope(|threads| {
        threads.spawn(move || {
            while wait.recv_timeout(Duration::from_millis(500)) == Err(RecvTimeoutError::Timeout) {
                if std::fs::read_to_string(&errors).is_ok_and(|e| has_write_errors(&e)) {
                    tracing::error!(pool = pool.name, "the new disk can't be written");
                    let _ = try_run("btrfs", &["replace", "cancel", &path]);
                }
            }
        });
        let result = work();
        drop(done);
        result
    })
}

fn has_write_errors(stats: &str) -> bool {
    stats
        .lines()
        .filter_map(|line| line.split_once(' '))
        .any(|(what, count)| matches!(what, "write_errs" | "flush_errs") && count.trim() != "0")
}

/// Lets the next check try a pool's second copies at once.
fn copy_again(pool: &str) {
    COPIED.lock().expect("copied pools").remove(pool);
    UNREPAIRED.lock().expect("unrepaired pools").remove(pool);
}

/// The disks an open mirror writes to: connected and completely copied to.
fn disks_in_use(pool: &ManagedPool) -> Result<Vec<String>, Refusal> {
    let mut live = live_disks(&pool.uuid)?;
    live.iter().try_for_each(|id| answers(id))?;
    live.retain(|id| pool.disks.contains(id) && device_id(pool, id).is_some_and(|d| d > 0));
    Ok(live)
}

/// Whether an open mirror uses all of its disks. Btrfs never takes one back
/// that dropped out, so they have all been there since it was opened or the
/// last copy ended.
pub fn is_whole(pool: &ManagedPool) -> bool {
    disks_in_use(pool).is_ok_and(|used| pool.disks.iter().all(|id| used.contains(id)))
}

fn note_dropped(state: &StateFiles, pool: &ManagedPool) -> Result<bool, Refusal> {
    let used = disks_in_use(pool)?;
    let away: Vec<String> = pool
        .disks
        .iter()
        // Without any disk nothing is written.
        .filter(|id| !used.is_empty() && !used.contains(id))
        .cloned()
        .collect();
    note_away(state, pool, &away)
}

fn note_away(state: &StateFiles, pool: &ManagedPool, away: &[String]) -> Result<bool, Refusal> {
    let mut after = state.durable();
    let before = after.clone();
    let since = newest_commit(pool, away);
    mark_away(&mut after, pool, away, since);
    if (&after.one_copy, &after.unproven, &after.away)
        == (&before.one_copy, &before.unproven, &before.away)
    {
        return Ok(false);
    }
    if !pool.encrypted {
        // At start-up its unit would open the pool with these disks in use.
        super::pools::remove_unit(&pool.name)?;
    }
    state.update_durable(|s| {
        mark_away(s, pool, away, since);
        Ok(true)
    })
}

/// The newest commit on the disks a mirror goes on with.
fn newest_commit(pool: &ManagedPool, away: &[String]) -> Option<u64> {
    let others = pool.disks.iter().filter(|id| !away.contains(id));
    others
        .filter_map(|id| superblock(&contents(pool, id)?, &pool.uuid))
        .map(|s| s.generation)
        .max()
}

/// Saves that a mirror goes on without `disk`, once it is open. The marks of
/// its other disks stay.
pub fn goes_on_without(state: &StateFiles, pool: &ManagedPool, disk: &str) -> Result<(), Refusal> {
    if disks_in_use(pool)?.iter().any(|id| id == disk) {
        return Ok(());
    }
    state.update_durable(|s| {
        s.unproven.insert(disk.to_owned(), pool.name.clone());
        Ok(())
    })
}

fn mark_away(
    durable: &mut super::state::Durable,
    pool: &ManagedPool,
    away: &[String],
    since: Option<u64>,
) {
    durable.one_copy.insert(pool.name.clone());
    if away.is_empty() {
        return;
    }
    for id in &pool.disks {
        if !away.contains(id) {
            durable.unproven.remove(id);
            durable.away.remove(id);
            continue;
        }
        durable.unproven.insert(id.clone(), pool.name.clone());
        let open = durable.away.get(id).is_some_and(|a| a.returned.is_none());
        if let Some(since) = since.filter(|_| !open) {
            durable.away.insert(
                id.clone(),
                Away {
                    pool: pool.name.clone(),
                    since,
                    lacks: since,
                    time: Some(super::now()),
                    returned: None,
                    changed: None,
                },
            );
        }
    }
}

/// Whether a pool's second copies couldn't be made or checked.
pub fn unrepaired(pool: &str) -> bool {
    UNREPAIRED
        .lock()
        .expect("unrepaired pools")
        .contains_key(pool)
}

/// How far a mirror with all disks `connected` is with its second copies.
pub fn second_copy(
    durable: &super::state::Durable,
    pool: &str,
    connected: bool,
) -> Option<SecondCopy> {
    if !connected || !durable.one_copy.contains(pool) {
        return None;
    }
    if READING.lock().expect("pools being read").contains(pool) {
        return Some(SecondCopy::Checking);
    }
    let ended = UNREPAIRED
        .lock()
        .expect("unrepaired pools")
        .get(pool)
        .copied();
    Some(
        ended
            .filter(|_| !health::pool_busy(pool))
            .unwrap_or(SecondCopy::Updating),
    )
}

fn copy_later(state: &StateFiles, pool: &ManagedPool) {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    let copied = || COPIED.lock().expect("copied pools");
    let again = if unrepaired(&pool.name) {
        24 * HOUR
    } else {
        HOUR
    };
    if copied()
        .get(&pool.name)
        .is_some_and(|t| t.elapsed() < again)
    {
        return;
    }
    let live = live_disks(&pool.uuid).unwrap_or_default();
    let missing: Vec<&String> = pool.disks.iter().filter(|d| !live.contains(d)).collect();
    let late = match missing[..] {
        [] => None,
        [id] if by_id(id).is_some() => Some(id.clone()),
        _ => {
            if missing.iter().all(|id| by_id(id).is_some()) {
                // Connected again, but btrfs only uses them after a restart.
                let mut unrepaired = UNREPAIRED.lock().expect("unrepaired pools");
                unrepaired.insert(pool.name.clone(), SecondCopy::Failed);
            }
            return;
        }
    };
    let key = format!("{}/replace", pool.name);
    // Busy: the next check tries again.
    if health::pool_busy(&pool.name) || !health::claim(&key) {
        return;
    }
    let started = Instant::now();
    copied().insert(pool.name.clone(), started);
    let (state, pool) = (state.clone(), pool.clone());
    std::thread::spawn(move || {
        let copied_to = late.map_or(Ok(()), |id| bring_back(&state, &pool, &id));
        let complete = copied_to.is_ok();
        let made = copied_to.and_then(|()| two_copies(&pool.name));
        health::release(&key);
        // What a check repaired is only good once another one finds nothing.
        let checked = made
            .and_then(|()| health::scrub(&state, &pool.name))
            .and_then(|result| match result {
                "repaired" => health::scrub(&state, &pool.name),
                _ => Ok(result),
            });
        if complete && !is_whole(&pool) {
            // A disk dropped out since, and may be back already.
            copied().remove(&pool.name);
            return;
        }
        let mut reason = SecondCopy::Failed;
        let well = match checked {
            Ok(result) => result == "ok" && state.durable().unproven_disk(&pool).is_none(),
            Err(e) => {
                tracing::error!(pool = pool.name, %e, "second copies");
                if e.0 == "operation-running" {
                    copied().remove(&pool.name);
                    return;
                }
                if e.0 == "damaged-copy" {
                    reason = SecondCopy::Damaged;
                }
                false
            }
        };
        // A disk dropped out meanwhile.
        if copied().get(&pool.name) != Some(&started) {
            return;
        }
        if !well {
            let mut unrepaired = UNREPAIRED.lock().expect("unrepaired pools");
            unrepaired.insert(pool.name.clone(), reason);
        } else if let Err(e) = copies_are_good(&state, &pool.name) {
            tracing::error!(pool = pool.name, %e, "second copies");
        }
    });
}

/// All data of a pool has two copies, and they were checked.
pub fn copies_are_good(state: &StateFiles, pool: &str) -> Result<(), Refusal> {
    let durable = state.durable();
    let whole = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .is_some_and(is_whole);
    if !whole {
        return Err(Refusal(
            "missing-member",
            format!("a disk of {pool} dropped out meanwhile"),
        ));
    }
    state.update_durable(|s| {
        s.one_copy.remove(pool);
        let own = s.pools.iter().find(|p| p.name == pool);
        let own = own.map(|p| p.disks.clone()).unwrap_or_default();
        // What a replaced disk has of its own stays known until it is erased.
        s.away
            .retain(|id, a| a.pool != pool || a.changed.is_some() && !own.contains(id));
        Ok(())
    })?;
    copy_again(pool);
    Ok(())
}

fn bring_back(state: &StateFiles, pool: &ManagedPool, id: &str) -> Result<(), Refusal> {
    let usable = || {
        let others = disks_in_use(pool)?;
        let ready = state.durable().unproven_disks(pool).eq([id])
            && pool.disks.iter().all(|d| (d == id) != others.contains(d))
            && is_ours(pool, id);
        ready.then_some(()).ok_or_else(|| {
            Refusal(
                "missing-member",
                format!("{id} can't be used while {} is open", pool.name),
            )
        })
    };
    let unchanged = || {
        let found = contents(pool, id).and_then(|path| superblock(&path, &pool.uuid));
        if found.is_some_and(|s| used_alone(&state.durable(), pool, id, &s)) {
            keep_apart(state, id)?;
            return Err(Refusal(
                "missing-member",
                format!("{id} has changes of its own"),
            ));
        }
        Ok(())
    };
    usable()?;
    unchanged()?;
    // Btrfs doesn't read a disk while an interrupted copy waits to go on.
    cancel(&format!("{POOL_ROOT}/{}", pool.name))?;
    read_others(pool, id)?;
    // The reading can take hours.
    usable()?;
    unchanged()?;
    state.update_durable(|s| {
        if let Some(away) = s.away.get_mut(id) {
            away.returned = Some(away.since);
        }
        Ok(())
    })?;
    renew(pool, id)
}

/// Converts what has only one copy, and makes sure nothing is left.
pub fn two_copies(pool: &str) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{pool}");
    // The kernel continues one that was interrupted, except on a pool from another system.
    loop {
        let (none, status) = health::capture("btrfs", &["balance", "status", &path]);
        if none {
            break;
        }
        if status.contains("is paused") {
            run("replace-failed", "btrfs", &["balance", "cancel", &path])?;
            continue;
        }
        std::thread::sleep(Duration::from_secs(5));
        if !super::mounted_at(&path) {
            return Err(Refusal("replace-failed", format!("{pool} is not open")));
        }
    }
    run(
        "replace-failed",
        "btrfs",
        &[
            "balance",
            "start",
            "-dconvert=raid1,soft",
            "-mconvert=raid1,soft",
            &path,
        ],
    )?;
    let shown = run("replace-failed", "btrfs", &["filesystem", "df", &path])?;
    if let Some(left) = one_copy_left(&shown) {
        return Err(Refusal(
            "replace-failed",
            format!("part of {pool} still has one copy: {left}"),
        ));
    }
    Ok(())
}

fn one_copy_left(shown: &str) -> Option<&str> {
    shown
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("GlobalReserve") && !l.contains(", RAID1"))
}

// Stops consumers and unmounts; stays fenced with holders until the kernel releases the filesystem.
fn close(state: &StateFiles, pool: &ManagedPool, reason: &str, boot: bool) -> Result<(), Refusal> {
    let _models = crate::apps::models::withdraw(pool);
    let fenced = state.runtime().locked_pools.get(&pool.name).cloned();
    let pulled = reason == PULLED;
    let closing = if pulled || reason == REBUILDING {
        reason
    } else {
        CLOSING
    };
    let in_use = if pulled { PULLED_IN_USE } else { IN_USE };
    let again = fenced.is_some_and(|f| f.starts_with(in_use));
    let new = !again && fence(state, &pool.name, Some(closing))?;
    CHECKED.lock().expect("checked pools").remove(&pool.name);
    TRIED.lock().expect("tried pools").remove(&pool.name);
    if new && reason != REBUILDING && is_mirror(pool) {
        // Its own missing disk may lack what was written meanwhile.
        if let Err(e) = note_dropped(state, pool) {
            tracing::error!(pool = pool.name, %e, "which disks were in use");
        }
    }
    if new
        && !boot
        && let Err(e) = super::shares::sync_runtime_exports(state)
    {
        tracing::error!(%e, "exports");
    }
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let places = mount_points(&pool.uuid);
    // Folders shown elsewhere go at once: apps and VMs take a while to stop.
    let (own, elsewhere): (Vec<_>, Vec<_>) = places.iter().partition(|p| below(p, &path));
    elsewhere.iter().for_each(|p| unmount(p));
    if !boot {
        stop_users(state, &pool.name, &places)?;
        elsewhere.iter().for_each(|p| unmount(p));
    }
    // The longest first: mounts below others go before them.
    let mut own = own;
    own.sort_by_key(|p| std::cmp::Reverse(p.len()));
    own.iter().for_each(|p| unmount(p));
    // Other pools wait for this check, and it is repeated anyway.
    let looks = if pulled && again { 1 } else { 20 };
    for look in 0..looks {
        if look > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        if mounted_devices(&pool.uuid).is_empty() {
            close_mappers(pool, &[]);
            fence(state, &pool.name, Some(reason))?;
            return Ok(());
        }
    }
    let left = mount_points(&pool.uuid);
    let users = holders(&pool.uuid, &left);
    fence(
        state,
        &pool.name,
        Some(&format!("{in_use}:{}", users.join(", "))),
    )?;
    for place in left.iter().filter(|_| !pulled) {
        if let Err(e) = run("command-failed", "mount", &["-o", "remount,ro,bind", place]) {
            tracing::error!(%e, "a pool with a wrong disk can still be written to");
        }
    }
    Err(Refusal(
        "disk-in-use",
        format!("{} is still in use by {}", pool.name, users.join(", ")),
    ))
}

fn unmount(place: &str) {
    if let Err(e) = stop_mount(place) {
        tracing::warn!(%e, "unmounting");
    }
}

/// Also stops what was mounted without a unit file.
fn stop_mount(place: &str) -> Result<(), Refusal> {
    let args = ["--path", "--suffix=mount", place];
    let unit = run("command-failed", "systemd-escape", &args)?;
    run("command-failed", "systemctl", &["stop", unit.trim()]).map(drop)
}

fn mount_points(uuid: &str) -> Vec<String> {
    let devices = mounted_devices(uuid);
    let table = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
    parse_mount_points(&table, &devices)
}

fn parse_mount_points(table: &str, devices: &[String]) -> Vec<String> {
    table
        .lines()
        .filter_map(|line| {
            let (mount, source) = line.split_once(" - ")?;
            let device = source.split(' ').nth(1)?;
            let name = Path::new(device).canonicalize();
            let name = name.as_deref().unwrap_or(Path::new(device)).file_name()?;
            devices
                .iter()
                .any(|d| name == d.as_str())
                .then(|| mount.split(' ').nth(4).map(str::to_owned))?
        })
        .collect()
}

pub fn below(path: &str, place: &str) -> bool {
    path == place
        || path
            .strip_prefix(place)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn containers(places: &[String]) -> Vec<String> {
    // Asking a stopped Docker would start it.
    if try_run("systemctl", &["is-active", "docker.service"]).is_none() {
        return Vec::new();
    }
    let ids = try_run("docker", &["ps", "--quiet", "--no-trunc"]).unwrap_or_default();
    let ids: Vec<&str> = ids.lines().collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let shown = try_run("docker", &[&["inspect"], ids.as_slice()].concat()).unwrap_or_default();
    let shown: Vec<Value> = serde_json::from_str(&shown).unwrap_or_default();
    shown
        .iter()
        .filter(|c| {
            c["Mounts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["Source"].as_str())
                .any(|s| places.iter().any(|p| below(s, p) || below(p, s)))
        })
        .filter_map(|c| c["Id"].as_str().map(str::to_owned))
        .collect()
}

fn stop_users(state: &StateFiles, pool: &str, places: &[String]) -> Result<(), Refusal> {
    let docker = crate::apps::Apps::docker_root()
        .is_some_and(|root| places.iter().any(|p| below(&root, p)))
        && try_run("systemctl", &["is-active", "docker.service"]).is_some();
    let containers = if docker {
        Vec::new()
    } else {
        containers(places)
    };
    let vms = running_vms(places);
    if !docker && containers.is_empty() && vms.is_empty() {
        return Ok(());
    }
    state.update_durable(|s| {
        let stopped = s.stopped.entry(pool.to_owned()).or_default();
        stopped.docker |= docker;
        stopped.containers.extend(containers.iter().cloned());
        stopped.vms.extend(vms.iter().cloned());
        Ok(())
    })?;
    if docker {
        let _ = try_run("systemctl", &["stop", "docker.service", "docker.socket"]);
    }
    for id in &containers {
        let _ = try_run("docker", &["stop", id]);
    }
    for vm in &vms {
        let _ = crate::vms::virsh("internal", &["shutdown", vm]);
    }
    let patience = Instant::now() + Duration::from_secs(60);
    for vm in &vms {
        let running = || {
            crate::vms::virsh("internal", &["domstate", vm]).is_ok_and(|s| s.trim() != "shut off")
        };
        while running() && Instant::now() < patience {
            std::thread::sleep(Duration::from_secs(1));
        }
        if running() {
            let _ = crate::vms::virsh("internal", &["destroy", vm]);
        }
    }
    Ok(())
}

fn holders(uuid: &str, places: &[String]) -> Vec<String> {
    let devices = mounted_devices(uuid);
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let dir = entry.path();
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let inside = |link: &Path| {
            std::fs::read_link(link)
                .is_ok_and(|t| places.iter().any(|p| below(&t.to_string_lossy(), p)))
        };
        let uses = inside(&dir.join("cwd"))
            || inside(&dir.join("root"))
            || std::fs::read_dir(dir.join("fd"))
                .into_iter()
                .flatten()
                .flatten()
                .any(|fd| inside(&fd.path()))
            || (places.is_empty()
                && std::fs::read_to_string(dir.join("mountinfo"))
                    .is_ok_and(|table| !parse_mount_points(&table, &devices).is_empty()));
        if uses && let Ok(name) = std::fs::read_to_string(dir.join("comm")) {
            names.insert(name.trim().to_owned());
        }
    }
    names.into_iter().take(5).collect()
}

fn running_vms(places: &[String]) -> Vec<String> {
    crate::vms::virsh("internal", &["list", "--name"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter(|name| {
            crate::vms::virsh("internal", &["dumpxml", name]).is_ok_and(|xml| {
                places
                    .iter()
                    .any(|p| xml.contains(&format!("'{p}/")) || xml.contains(&format!("'{p}'")))
            })
        })
        .map(str::to_owned)
        .collect()
}

fn binds(pool: &str) -> Vec<String> {
    let needs = format!("RequiresMountsFor={POOL_ROOT}/{pool}/");
    std::fs::read_dir("/etc/systemd/system")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_name().to_string_lossy().ends_with(".mount")
                && std::fs::read_to_string(entry.path()).is_ok_and(|unit| unit.contains(&needs))
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// The line that keeps a folder of a pool from being mounted while the pool
/// is closed: systemd would make an empty one on the system disk instead.
pub fn only_when_open(source: &str) -> String {
    let inside = source
        .strip_prefix(POOL_ROOT)
        .map_or(source, |rest| rest.trim_start_matches('/'));
    let pool = inside.split('/').next().unwrap_or_default();
    format!("ConditionPathIsMountPoint={POOL_ROOT}/{pool}\n")
}

fn shows_its_source(name: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let unit = std::fs::read_to_string(format!("/etc/systemd/system/{name}")).unwrap_or_default();
    let at = |key: &str| {
        let path = unit.lines().find_map(|line| line.strip_prefix(key))?;
        let folder = std::fs::metadata(path).ok()?;
        Some((folder.dev(), folder.ino()))
    };
    at("What=").is_some_and(|source| at("Where=") == Some(source))
}

/// Adds that line to the units that were written without it.
pub fn guard_binds(pool: &str) -> Result<(), Refusal> {
    for name in binds(pool) {
        let file = format!("/etc/systemd/system/{name}");
        let unit = std::fs::read_to_string(&file)
            .map_err(|e| Refusal("command-failed", format!("{file}: {e}")))?;
        if !unit.contains("ConditionPathIsMountPoint=") {
            let line = only_when_open(&format!("{POOL_ROOT}/{pool}"));
            let unit = unit.replacen("[Unit]\n", &format!("[Unit]\n{line}"), 1);
            super::pools::write_unit(&file, &unit)?;
        }
    }
    Ok(())
}

/// Removes the mount units that pools had before the server opened them all
/// itself.
pub fn remove_units() -> Result<(), Refusal> {
    const DIR: &str = "/etc/systemd/system";
    for entry in std::fs::read_dir(DIR).into_iter().flatten().flatten() {
        let unit = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if let Some(pool) = pool_of_unit(&unit) {
            super::pools::remove_unit(pool)?;
        }
    }
    Ok(())
}

fn pool_of_unit(unit: &str) -> Option<&str> {
    let (pool, _) = unit
        .strip_prefix("# Written by enzimOS Server for the pool ")?
        .split_once(".\n")?;
    Some(pool)
}

fn start_binds(pool: &str) {
    crate::vms::on_pool::adopt_library(pool);
    if let Err(e) = guard_binds(pool) {
        tracing::warn!(%e, "a folder of the pool");
    }
    for name in binds(pool) {
        let action = if shows_its_source(&name) {
            "start"
        } else {
            // An empty folder, mounted before the pool was open.
            "restart"
        };
        if let Err(e) = run("command-failed", "systemctl", &[action, &name]) {
            tracing::warn!(%e, "a folder of the pool");
        }
    }
}

/// Refuses while a running VM uses the pool: deleting doesn't stop VMs.
pub fn check_no_vms(pool: &ManagedPool) -> Result<(), Refusal> {
    let mut places = mount_points(&pool.uuid);
    places.push(format!("{POOL_ROOT}/{}", pool.name));
    let vms = running_vms(&places);
    if vms.is_empty() {
        return Ok(());
    }
    Err(Refusal(
        "pool-in-use",
        format!(
            "{} is used by the VM {}. Shut it down first",
            pool.name,
            vms.join(", ")
        ),
    ))
}

/// Unmounts a pool everywhere and locks it, to delete it. When something
/// still uses it, it is open again afterwards.
pub fn close_to_delete(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let options = options_for(is_foreign(state, &pool.name));
    let mut devices: Vec<String> = mounted_devices(&pool.uuid)
        .iter()
        .map(|d| format!("/dev/{d}"))
        .collect();
    let closed = unmount_all(pool, &path).and_then(|()| {
        pool.luks_members
            .iter()
            .filter(|m| Path::new(&format!("/dev/mapper/{}", m.mapper)).exists())
            .try_for_each(|m| run("destroy-failed", "cryptsetup", &["close", &m.mapper]).map(drop))
    });
    if let Err(e) = closed {
        if !super::mounted_at(&path) {
            let unlocked: Vec<String> = pool
                .luks_members
                .iter()
                .map(|m| format!("/dev/mapper/{}", m.mapper))
                .filter(|p| Path::new(p).exists())
                .collect();
            let opened = if pool.encrypted {
                mount_directly(pool, &options, &unlocked)
            } else {
                if devices.is_empty() {
                    devices.push(by_uuid(pool));
                }
                mount_directly(pool, &options, &devices)
            };
            if let Err(e) = opened {
                tracing::error!(pool = pool.name, %e, "not deleted, and not open any more");
            }
        }
        start_binds(&pool.name);
        return Err(e);
    }
    for unit in binds(&pool.name) {
        let _ = try_run("systemctl", &["disable", &unit]);
        let _ = std::fs::remove_file(format!("/etc/systemd/system/{unit}"));
    }
    super::pools::remove_unit(&pool.name)
}

fn unmount_all(pool: &ManagedPool, path: &str) -> Result<(), Refusal> {
    let (mut own, elsewhere): (Vec<_>, Vec<_>) = mount_points(&pool.uuid)
        .into_iter()
        .partition(|p| below(p, path));
    elsewhere.iter().for_each(|p| unmount(p));
    // The pool itself stays mounted while another place is busy.
    if !mount_points(&pool.uuid).iter().any(|p| !below(p, path)) {
        // The longest first: mounts below others go before them.
        own.sort_by_key(|p| std::cmp::Reverse(p.len()));
        own.iter().for_each(|p| unmount(p));
    }
    for _ in 0..20 {
        if mounted_devices(&pool.uuid).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let users = holders(&pool.uuid, &mount_points(&pool.uuid));
    Err(Refusal(
        "pool-in-use",
        format!("{} is still in use by {}", pool.name, users.join(", ")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_is_only_pulled_when_none_of_its_devices_is_left() {
        let pulled = |devices: &[&str]| {
            let devices: Vec<String> = devices.iter().map(|d| d.to_string()).collect();
            all_gone(&devices, |d| !d.starts_with("gone"))
        };
        assert!(pulled(&["gone-1"]));
        assert!(pulled(&["gone-1", "gone-2"]));
        assert!(!pulled(&["gone-1", "dm-2"]));
        assert!(!pulled(&[]));
    }

    #[test]
    fn only_a_copy_that_could_go_on_counts_as_left() {
        let ended = "Started on 23.Dec 03:01:02, canceled on 23.Dec 03:04:05 at 0.0%, 0 write errs, 0 uncorr. read errs";
        assert!(!copy_left("Never started"));
        assert!(!copy_left(ended));
        assert!(copy_left(&ended.replace("canceled", "suspended")));
        assert!(copy_left("6.1% done, 0 write errs, 0 uncorr. read errs"));
    }

    #[test]
    fn a_mirror_accepts_its_own_disks_and_no_others() {
        let ids = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let judged =
            |adding: &str, live: &str| judge(&ids("a b"), &ids("old"), &ids(adding), &ids(live));
        assert_eq!(judged("", "a b"), Verdict::Own);
        // One disk died, or a new one is being copied to.
        assert_eq!(judged("", "a"), Verdict::Own);
        assert_eq!(judged("c", "a b c"), Verdict::Own);
        assert_eq!(judged("c", "a c"), Verdict::Own);
        assert_eq!(judged("", "a b c"), Verdict::Grown(ids("c")));
        // Never taken in, not even beside all the others.
        assert_eq!(judged("", "a old"), Verdict::Old);
        assert_eq!(judged("", "a b old"), Verdict::Old);
        assert_eq!(judged("", "a c"), Verdict::Unknown);
    }

    #[test]
    fn only_a_complete_and_newest_set_of_disks_is_offered() {
        let offered = |disks: &[(&str, u64, u64)]| {
            let found = disks.iter().map(|&(id, device, generation)| {
                let on_disk = Super {
                    device,
                    generation,
                    devices: 2,
                    root: generation,
                    log: 0,
                };
                (id.to_owned(), on_disk)
            });
            complete(&found.collect())
        };
        let new = Some(vec!["a".to_owned(), "new".to_owned()]);
        assert_eq!(offered(&[("a", 1, 90), ("new", 2, 90)]), new);
        assert_eq!(
            offered(&[("a", 1, 90), ("new", 2, 90), ("old", 2, 50)]),
            new
        );
        // The disk that is left with one that stayed behind, or alone.
        assert_eq!(offered(&[("a", 1, 90), ("old", 2, 50)]), None);
        assert_eq!(offered(&[("a", 1, 90)]), None);
        // An unfinished copy, and two disks that both claim one place.
        assert_eq!(offered(&[("a", 1, 90), ("new", 0, 90)]), None);
        assert_eq!(offered(&[("a", 1, 90), ("b", 2, 90), ("c", 2, 90)]), None);
        // A power cut between writing the two disks isn't old data.
        assert_eq!(offered(&[("a", 1, 90), ("new", 2, 89)]), new);
    }

    #[test]
    fn a_disk_that_saved_less_than_the_others_is_stale() {
        let own = ["a".to_owned(), "b".to_owned()];
        // Device id, generation and log of each disk.
        let is_stale = |disks: [(u64, u64, u64); 2], marked: &str| {
            let found = own
                .iter()
                .cloned()
                .zip(disks.map(|(device, generation, log)| Super {
                    device,
                    generation,
                    devices: 2,
                    root: generation,
                    log,
                }));
            stale(&found.collect(), &own, |id| id == marked)
                .into_iter()
                .cloned()
                .collect::<String>()
        };
        assert_eq!(is_stale([(1, 90, 0), (2, 90, 0)], "a"), "");
        assert_eq!(is_stale([(1, 90, 7), (2, 90, 7)], ""), "");
        // Whichever was thought to be good before, and however little it lacks.
        assert_eq!(is_stale([(1, 90, 0), (2, 89, 0)], ""), "b");
        assert_eq!(is_stale([(1, 90, 0), (2, 89, 9)], "a"), "b");
        assert_eq!(is_stale([(1, 90, 7), (2, 90, 0)], "a"), "b");
        // An earlier copy was cut short.
        assert_eq!(is_stale([(0, 90, 0), (2, 90, 0)], ""), "a");
        // It can't be told which one is newer: only one is used.
        assert_eq!(is_stale([(1, 90, 9), (2, 90, 7)], "a"), "a");
        assert_eq!(is_stale([(1, 90, 9), (2, 90, 7)], ""), "b");
    }

    #[test]
    fn the_disks_left_in_use_have_what_the_missing_one_lacks() {
        let pool: ManagedPool = serde_json::from_value(json!({
            "name": "mir", "kind": "btrfs", "layout": "mirror", "disks": ["a", "b"], "uuid": "u",
        }))
        .unwrap();
        let mut durable = super::super::state::Durable::default();
        let mut marked = |away: &[&str]| {
            let away: Vec<String> = away.iter().map(|id| (*id).to_owned()).collect();
            mark_away(&mut durable, &pool, &away, Some(9));
            let own = |id: &str, generation| {
                let found = Super {
                    device: 1,
                    generation,
                    devices: 2,
                    root: 1,
                    log: 0,
                };
                used_alone(&durable, &pool, id, &found)
            };
            for id in ["a", "b"] {
                let marked = durable.unproven.contains_key(id);
                assert!(!own(id, 9) && own(id, 10) == marked, "{id}");
            }
            durable.unproven.keys().cloned().collect::<String>()
        };
        assert_eq!(marked(&["a"]), "a");
        // The other one went during the last check, then both were gone.
        assert_eq!(marked(&["b"]), "b");
        assert_eq!(marked(&[]), "b");
    }

    #[test]
    fn only_a_complete_reading_without_errors_is_good() {
        // A disk that is away has a section too, and btrfs ends without an error.
        let away = "Scrub device <missing disk> (id 1) canceled\nStatus: aborted\n\n";
        let out = |bad: &str| {
            let names = "read_errors csum_errors verify_errors super_errors uncorrectable_errors unverified_errors";
            let lines = names
                .split(' ')
                .map(|n| format!("\t{n}: {}\n", u8::from(n == bad)));
            format!("{away}Scrub device /dev/sdb (id 2) done\n") + &lines.collect::<String>()
        };
        assert_eq!(read_errors(&out(""), 2), Some(0));
        assert_eq!(read_errors(&out(""), 1), None);
        assert_eq!(read_errors(&out("csum_errors"), 2), Some(1));
        assert_eq!(read_errors(&(out("") + "Status: aborted"), 2), None);
        assert_eq!(read_errors("ERROR: scrubbing failed", 2), None);
    }

    #[test]
    fn an_encrypted_mirror_is_only_copied_to_its_own_encrypted_disk() {
        let mut pool: ManagedPool = serde_json::from_value(json!({
            "name": "mir", "kind": "btrfs", "layout": "mirror", "disks": [], "uuid": "u",
            "encrypted": true,
        }))
        .unwrap();
        let taken =
            |pool: &ManagedPool, to: &str| replace_args(pool, "2", to, "/srv/mir", false).is_ok();
        let raw = "/dev/disk/by-id/ata-NEW";
        assert!(taken(&pool, "/dev/mapper/enzimos-pool-mir-0123456789ab"));
        for other in [
            raw,
            "/dev/mapper/enzimos-pool-mir-two-0123456789ab",
            "/dev/mapper/other",
        ] {
            assert!(!taken(&pool, other), "{other}");
        }
        pool.encrypted = false;
        assert!(taken(&pool, raw));
    }

    #[test]
    fn only_the_mount_unit_of_a_pool_is_removed() {
        let unit = "# Written by enzimOS Server for the pool tank.\n[Mount]\n";
        assert_eq!(pool_of_unit(unit), Some("tank"));
        assert_eq!(pool_of_unit("# Written by enzimOS Server.\n"), None);
        assert_eq!(
            only_when_open("/srv/pools/tank/vm-library"),
            "ConditionPathIsMountPoint=/srv/pools/tank\n"
        );
    }

    #[test]
    fn the_last_change_is_the_newest_subvolume_time() {
        let trees = "\titem 3 key (FS_TREE ROOT_ITEM 0)\n\t\tctime 1700000100.5 (2023-11-14)\n\
                     \t\totime 1800000000.0 (2027-01-15)\n\t\tctime 1700000200.0 (2023-11-14)\n\
                     \t\tctime 0.0 (1970-01-01)\n";
        assert_eq!(latest_change(trees), Some(1_700_000_200));
        assert_eq!(latest_change("\t\tctime 0.0 (1970-01-01)\n"), None);
    }
}
