//! Replacing a failed disk of a redundant pool with an empty one.
//!
//! - ZFS (mirror, RAIDZ): `zpool replace`, then the resilver is waited for.
//! - btrfs mirror: mounted degraded if the disk is gone, `btrfs replace`,
//!   then a balance converts anything written while degraded back to
//!   mirrored chunks. In an encrypted pool the new disk is encrypted with
//!   the pool's own recovery key first.
//! - An array with SnapRAID parity: the new disk gets XFS (encrypted like
//!   the rest of an encrypted array) at the old disk's place, SnapRAID
//!   rebuilds its files from parity, checks them, and syncs.
//!
//! The plan names both disks; only the new disk is written to.

use std::path::Path;

use enzimos_server_protocol::{DiskRole, PoolKind, SecondCopy, StorageDisk};
use serde_json::{Value, json};

use super::array;
use super::encryption::LockedString;
use super::erase::{Changes, Contents};
use super::health;
use super::import::{ImportDisk, check_import_identities, import_disk};
use super::layout::Leaf;
use super::pool_crypto::{self, PendingMappings};
use super::pools::PlannedDisk;
use super::state::{ArrayDisk, LuksMember, ManagedPool, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// The part of a disk id that also appears in its `/dev/disk/by-id` names.
pub(super) fn id_needle(id: &str) -> &str {
    id.strip_prefix("serial-").unwrap_or(id)
}

/// The vdev to name in `zpool replace` for a member: its path, or the GUID
/// ZFS shows for a device that is gone (`was /dev/...`).
pub fn zfs_vdev(status: &str, needles: &[&str]) -> Option<String> {
    let mut in_config = false;
    for line in status.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("config:") {
            in_config = true;
            continue;
        }
        if trimmed.starts_with("errors:") {
            break;
        }
        if !in_config || trimmed.is_empty() || trimmed.starts_with("NAME") {
            continue;
        }
        let name = trimmed.split_whitespace().next().unwrap_or_default();
        if needles.iter().any(|n| !n.is_empty() && trimmed.contains(n)) {
            return Some(name.to_owned());
        }
    }
    None
}

/// The btrfs device id of a member: the one at `device`, or with `None` the
/// one btrfs reports missing.
pub fn btrfs_devid(show: &str, device: Option<&str>) -> Option<String> {
    show.lines().find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first() != Some(&"devid") {
            return None;
        }
        let devid = words.get(1)?.to_string();
        let path = words
            .iter()
            .position(|w| *w == "path")
            .map(|i| words[i + 1..].join(" "))
            .unwrap_or_default();
        let missing = path.contains("missing") || line.contains("MISSING");
        match device {
            None if missing => Some(devid),
            Some(dev) if !missing && canonical(&path) == canonical(dev) => Some(devid),
            _ => None,
        }
    })
}

fn canonical(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

/// Where a member sits in an array: SnapRAID's disk name and the record.
fn array_slot(pool: &ManagedPool, id: &str) -> Option<(String, ArrayDisk)> {
    let array = pool.array.as_ref()?;
    if let Some(i) = array.disks.iter().position(|d| d.id == id) {
        return Some((format!("d{}", i + 1), array.disks[i].clone()));
    }
    array
        .parity_disk
        .as_ref()
        .filter(|d| d.id == id && array.parity_mode == "snapraid")
        .map(|d| ("parity".to_owned(), d.clone()))
}

/// `disk-replace`: `{pool, old, new}` (disk ids).
pub struct DiskReplace {
    pub state: StateFiles,
}

impl Provider for DiskReplace {
    fn name(&self) -> &'static str {
        "disk-replace"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool_name = param_str(params, "pool")?;
        let old_id = param_str(params, "old")?;
        let new_id = param_str(params, "new")?;
        let durable = self.state.durable_checked()?;
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == pool_name)
            .ok_or_else(|| Refusal("pool-not-found", pool_name.into()))?;
        if !health::redundant(pool) {
            return Err(Refusal(
                "pool-unsupported",
                format!("{pool_name} keeps no copies or parity, so a lost disk can't be rebuilt"),
            ));
        }
        let encrypted_array = pool.array.as_ref().is_some_and(array::encrypted);
        let needs_key = encrypted_array || (pool.encrypted && pool.kind == PoolKind::Btrfs);
        if needs_key && params["prepId"].as_str().is_none_or(str::is_empty) {
            let key = if encrypted_array {
                "passphrase"
            } else {
                "recovery key"
            };
            return Err(Refusal(
                "confirmation-required",
                format!("enter the {key} of {pool_name} first"),
            ));
        }
        if health::pool_busy(pool_name) {
            return Err(Refusal(
                "operation-running",
                format!("{pool_name} is busy with a check or a replacement"),
            ));
        }
        if pool.kind == PoolKind::Zfs
            && let Some(reason) = self.state.runtime().locked_pools.get(pool_name)
            && super::mirror::is_fence(reason)
        {
            return Err(Refusal(
                "pool-fenced",
                format!(
                    "{pool_name} may have newer files on a disk that isn't connected; Pools says what to do"
                ),
            ));
        }
        if super::mirror::other_disks(pool, &durable.replaced_disks).is_some() {
            return Err(Refusal(
                "request-invalid",
                format!("{pool_name} has all its disks; open it with them first"),
            ));
        }
        let inventory = inventory::gather(&durable)?;
        // An upgrade swaps a working ZFS member for a larger disk while the
        // pool keeps its redundancy; with autoexpand the pool grows once
        // every disk of a vdev is larger.
        let upgrade = params["upgrade"] == true;
        let mut leaf = None;
        if upgrade {
            let present = inventory.iter().any(|d| d.disk.id == old_id);
            if pool.kind != PoolKind::Zfs || !pool.disks.iter().any(|d| d == old_id) || !present {
                return Err(Refusal(
                    "request-invalid",
                    format!("{old_id} is not a working disk of the ZFS pool {pool_name}"),
                ));
            }
            let old = inventory.iter().find(|d| d.disk.id == old_id);
            if let Some(d) = old.filter(|d| d.identity_shared) {
                return Err(super::erase::shared_identity(d));
            }
            leaf = Some(upgrade_leaf(pool, old.map_or("", |d| d.by_id.as_str()))?);
        } else if !health::replaceable(pool, &durable, &inventory)
            .iter()
            .any(|d| d == old_id)
            && !durable
                .replacements
                .values()
                .any(|r| r.pool == pool_name && r.old == old_id)
        {
            return Err(Refusal(
                "request-invalid",
                format!("{old_id} is not a missing or failing disk of {pool_name}"),
            ));
        }
        let connected = |id: &str| inventory.iter().find(|d| d.disk.id == id);
        let is_connected = |id: &String| connected(id).is_some();
        let returned = super::zfs_return::second_copy(&durable, pool);
        if returned == Some(SecondCopy::Updating) && is_connected(&old_id.to_owned()) {
            return Err(Refusal(
                "operation-running",
                format!(
                    "a disk of {pool_name} is being brought up to date; wait until that is done"
                ),
            ));
        }
        let older = !upgrade
            && match pool.kind {
                PoolKind::Btrfs => super::mirror::may_be_older(&durable, pool, is_connected),
                _ => returned.is_some() && connected(old_id).is_none(),
            };
        let newer_on: Vec<&str> = pool
            .disks
            .iter()
            .filter(|id| older && !is_connected(id))
            .map(|id| id_needle(id))
            .collect();
        if older && connected(old_id).is_some() {
            return Err(Refusal(
                "request-invalid",
                format!(
                    "newer files of {pool_name} may be on {}. Connect that disk, or replace it first, and leave this one in",
                    newer_on.join(", ")
                ),
            ));
        }
        // When none is known to be good, any of them can go.
        if !durable.unproven_disks(pool).any(|d| d == old_id)
            && let Some(bad) = durable.unproven_disk(pool)
            && connected(old_id).is_some()
        {
            let bad = connected(bad).map_or_else(
                || id_needle(bad).to_owned(),
                |d| format!("{} {}", d.disk.model, d.disk.serial),
            );
            return Err(Refusal(
                "request-invalid",
                format!(
                    "{bad} may not hold a good copy of everything in {pool_name}. Replace that disk first and leave this one in"
                ),
            ));
        }
        let new = inventory
            .iter()
            .find(|d| d.disk.id == new_id)
            .ok_or_else(|| Refusal("disk-not-found", new_id.into()))?;
        if let Some(refused) = super::erase::given_to_vm(new) {
            return Err(refused);
        }
        if !can_take(&new.role, pool_name) {
            return Err(Refusal(
                "disk-not-empty",
                format!("{} is not empty", new.disk.model),
            ));
        }
        super::burnin::guard([(new.disk.id.as_str(), new.by_id.as_str())])?;
        if new.by_id.is_empty() {
            return Err(Refusal("disk-no-identity", new.disk.model.clone()));
        }
        if new.identity_shared {
            return Err(super::erase::shared_identity(new));
        }
        let contents = super::erase::review(&[PlannedDisk::of(new)])?;
        let old = inventory.iter().find(|d| d.disk.id == old_id);
        let needed = match old {
            Some(old) if upgrade => old.disk.size_bytes,
            _ => {
                let sector = std::fs::read_to_string(format!(
                    "/sys/block/{}/queue/logical_block_size",
                    new.disk.name
                ))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(4096);
                needed_size(pool, old_id, old, &inventory, sector)
            }
        };
        if new.disk.size_bytes < needed {
            return Err(Refusal(
                "request-invalid",
                format!("{} is too small for {pool_name}", new.disk.model),
            ));
        }
        let steps: &[&str] = match pool.kind {
            PoolKind::Zfs => &["replace-zfs", "replace-resilver"],
            PoolKind::Btrfs => &["replace-btrfs", "replace-balance"],
            PoolKind::Array => &[
                "replace-format",
                "replace-rebuild",
                "replace-check",
                "replace-sync",
            ],
        };
        let prep = |key: &str| match needs_key {
            true => params[key].clone(),
            false => Value::Null,
        };
        let warning = if new.role == DiskRole::Empty {
            crate::vms::refuse_vm_erase(&self.state, new_id)?;
            durable.vm_warning()?
        } else {
            None
        };
        Ok(json!({
            "vmPoolWarning": warning,
            "pool": pool_name,
            "kind": pool.kind,
            "old": {
                "id": old_id,
                "model": old.map(|d| d.disk.model.clone()).unwrap_or_default(),
                "serial": old.map(|d| d.disk.serial.clone()).unwrap_or_else(|| id_needle(old_id).to_owned()),
                "sizeBytes": old.map(|d| d.disk.size_bytes).unwrap_or(needed),
                "present": old.is_some(),
                "byId": old.map(|d| d.by_id.clone()).unwrap_or_default(),
            },
            "disks": [import_disk(new)],
            "contents": contents,
            "upgrade": upgrade,
            "older": older,
            "newerOn": newer_on,
            "leaf": leaf,
            "erases": "replace",
            "fromParity": pool.kind == PoolKind::Array,
            "lastParityUpdate": last_parity_update(&durable, pool),
            "encrypted": needs_key,
            "prepId": prep("prepId"),
            "prepActor": prep("prepActor"),
            "prepSession": prep("prepSession"),
            "stepIds": steps,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let pool = param_str(&plan, "pool")?.to_owned();
                let key = format!("{pool}/replace");
                if health::pool_busy(&pool) || !health::claim(&key) {
                    return Err(Refusal(
                        "operation-running",
                        format!("{pool} is busy with a check or a replacement"),
                    ));
                }
                let result = replace(&state, &plan, &progress);
                health::release(&key);
                result
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// When an array's parity was last brought up to date, and whether the
/// latest update failed.
fn last_parity_update(durable: &super::state::Durable, pool: &ManagedPool) -> Value {
    let Some(array) = pool.array.as_ref() else {
        return Value::Null;
    };
    let record = durable.checks.get(&format!("{}/sync", pool.name));
    let status = array::parity_status(array, record.and_then(|r| r.last_ok));
    let failed = record.and_then(|r| r.last_result.as_deref()) == Some("failed");
    json!({ "at": status.last_sync, "failed": failed })
}

/// The smallest whole disk `zpool replace` takes for the member that
/// matches one of `needles`. `sizes` is `zpool list -Hpv -o name,size`.
///
/// ZFS compares the new disk's usable space with the member's share of its
/// vdev, which a larger member doesn't raise.
fn zfs_needed(status: &str, sizes: &str, needles: &[&str], sector: u64) -> Option<u64> {
    const MIB: u64 = 1024 * 1024;
    let member = zfs_vdev(status, needles)?;
    let mut vdev = None;
    let mut members = 0;
    let mut found = false;
    for line in status.lines().skip_while(|l| !l.trim().starts_with("NAME")) {
        let body = line.trim_start_matches('\t');
        let depth = (body.len() - body.trim_start_matches(' ').len()) / 2;
        let name = body.split_whitespace().next().unwrap_or_default();
        if depth < 2 {
            if found {
                break;
            }
            vdev = (depth == 1).then_some(name);
            members = 0;
        }
        members += u64::from(depth == 2);
        found |= name == member;
    }
    let vdev = vdev.filter(|_| found)?;
    let size: u64 = sizes.lines().find_map(|line| {
        let (name, size) = line.trim().split_once('\t')?;
        (name == vdev).then(|| size.trim().parse().ok())?
    })?;
    let share = match vdev.split('-').next()? {
        "mirror" => size,
        "raidz1" | "raidz2" | "raidz3" => size.div_ceil(members),
        _ => return None,
    };
    // Labels and boot area take 4.5 MiB of the partition, a multiple of 2048
    // sectors. Outside it are 2048 sectors in front, 16384 reserved ones and
    // the backup partition table.
    let partition = (share + 4 * MIB + MIB / 2).next_multiple_of(2048 * sector);
    Some(partition + (2048 + 16384 + 34) * sector)
}

/// What Btrfs uses of the disk to replace. Of a missing one it may not know
/// that (it shows 0), and takes the least it uses of another.
fn btrfs_needed(show: &str, old: Option<&str>) -> Option<u64> {
    let mut devices = super::pools::btrfs_devices(show);
    devices.retain(|(_, size, _)| *size > 0);
    let old = match old {
        Some(old) => devices
            .iter()
            .find(|(_, _, device)| !device.is_empty() && canonical(device) == canonical(old)),
        None => devices.iter().find(|(_, _, device)| device.is_empty()),
    };
    old.or_else(|| devices.iter().min_by_key(|(_, size, _)| *size))
        .map(|(_, size, _)| *size)
}

/// The smallest size a replacement with `sector`-byte sectors may have.
pub(super) fn needed_size(
    pool: &ManagedPool,
    old_id: &str,
    old: Option<&StorageDisk>,
    inventory: &[StorageDisk],
    sector: u64,
) -> u64 {
    if let Some((slot, disk)) = array_slot(pool, old_id) {
        let array = pool.array.as_ref().expect("an array");
        return if slot == "parity" {
            array.disks.iter().map(|d| d.size_bytes).max().unwrap_or(0)
        } else {
            disk.size_bytes
        };
    }
    if pool.kind == PoolKind::Zfs
        && let Some(status) = try_run("zpool", &["status", "-P", &pool.name])
        && let Some(sizes) = try_run("zpool", &["list", "-HpPv", "-o", "name,size", &pool.name])
    {
        let link = old.map_or("", |d| d.by_id.rsplit('/').next().unwrap_or_default());
        if let Some(needed) = zfs_needed(&status, &sizes, &[link, id_needle(old_id)], sector) {
            return needed;
        }
    }
    if pool.kind == PoolKind::Btrfs
        && let Some(show) = super::mirror::show(pool)
        && let Some(needed) = btrfs_needed(&show, old.map(|d| d.by_id.as_str()))
    {
        return needed;
    }
    if let Some(old) = old {
        return old.disk.size_bytes;
    }
    // A missing member of a mirror or RAIDZ: as large as the smallest other
    // member.
    pool.disks
        .iter()
        .filter_map(|id| inventory.iter().find(|d| &d.disk.id == id))
        .map(|d| d.disk.size_bytes)
        .min()
        .unwrap_or(0)
}

fn replace(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let pool_name = param_str(plan, "pool")?.to_owned();
    let old_id = plan["old"]["id"]
        .as_str()
        .ok_or_else(|| Refusal("plan-invalid", "old".into()))?
        .to_owned();
    let new: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let [new] = new.as_slice() else {
        return Err(Refusal("plan-invalid", "one new disk".into()));
    };
    progress("checking-disks");
    let durable = state.durable_checked()?;
    let pool = durable
        .pools
        .iter()
        .find(|p| p.name == pool_name)
        .cloned()
        .ok_or_else(|| Refusal("pool-not-found", pool_name.clone()))?;
    if !pool.disks.contains(&old_id) {
        return Err(Refusal(
            "plan-stale",
            format!("{old_id} is no longer in the pool"),
        ));
    }
    let inventory = inventory::gather(&durable)?;
    check_import_identities(std::slice::from_ref(new), &inventory)?;
    super::burnin::guard([(new.id.as_str(), new.by_id.as_str())])?;
    // The new disk must still be the empty disk that was reviewed.
    match inventory.iter().find(|d| d.disk.id == new.id) {
        Some(d) if can_take(&d.role, &pool_name) && !d.identity_shared => {
            if durable.is_given_to_vm(d) {
                return Err(Refusal(
                    "disk-not-empty",
                    "This disk belongs to a virtual machine.".into(),
                ));
            }
            if d.role == DiskRole::Empty {
                durable.check_vm_warning(&plan["vmPoolWarning"])?;
                crate::vms::refuse_vm_erase(state, &new.id)?;
            }
        }
        _ => {
            return Err(Refusal(
                "plan-stale",
                format!(
                    "{} {} isn't the empty disk that was reviewed; nothing was changed, review it again",
                    new.model, new.serial
                ),
            ));
        }
    }
    let reviewed = super::erase::reviewed(plan, &new.into())?;
    let old_by_id = plan["old"]["byId"].as_str().unwrap_or_default().to_owned();
    match pool.kind {
        PoolKind::Zfs => {
            // An upgrade swaps exactly the reviewed leaf, found again before
            // anything changes: the same pool, device, role and disk.
            let vdev = if plan["upgrade"] == true {
                let reviewed_leaf: Leaf = serde_json::from_value(plan["leaf"].clone())
                    .map_err(|_| Refusal("plan-invalid", "the reviewed device".into()))?;
                let leaf = upgrade_leaf(&pool, &old_by_id)?;
                if leaf != reviewed_leaf {
                    return Err(Refusal(
                        "plan-stale",
                        format!(
                            "{} changed since it was reviewed; nothing was changed, review it again",
                            pool.name
                        ),
                    ));
                }
                leaf.path
            } else {
                let status = run("command-failed", "zpool", &["status", "-P", &pool.name])?;
                let link = old_by_id.rsplit('/').next().unwrap_or_default();
                zfs_vdev(&status, &[link, id_needle(&old_id)]).ok_or_else(|| {
                    Refusal(
                        "plan-stale",
                        format!("ZFS does not list {old_id} in {}", pool.name),
                    )
                })?
            };
            replace_zfs(
                &pool,
                &vdev,
                new,
                &reviewed,
                plan["upgrade"] == true,
                progress,
            )?;
        }
        PoolKind::Btrfs => {
            let key = pool.encrypted.then(|| held_key(&pool, &old_id, plan));
            let replacing = Replacing {
                old_id: &old_id,
                old_by_id: &old_by_id,
                new,
                reviewed: &reviewed,
                key: key.transpose()?,
            };
            replace_btrfs(state, &pool, &replacing, progress)?;
            return Ok(json!({ "pool": pool_name, "replaced": old_id, "with": new.id }));
        }
        PoolKind::Array => {
            let config = pool.array.as_ref().expect("an array");
            let passphrase = array::held_passphrase(config, plan)?;
            let member = replace_array(
                state,
                &pool,
                &old_id,
                new,
                &reviewed,
                passphrase.as_deref(),
                progress,
            )?;
            state.update_durable(|s| {
                s.replacements
                    .retain(|_, r| r.pool != pool_name || r.old != old_id);
                if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool_name)
                    && let Some(a) = p.array.as_mut()
                {
                    for d in a.disks.iter_mut().chain(a.parity_disk.iter_mut()) {
                        if d.id == old_id {
                            *d = member.clone();
                        }
                    }
                }
                if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool_name) {
                    replace_member_id(&mut p.disks, &old_id, &new.id);
                }
                s.gone_files.remove(&pool_name);
                let key = format!("{pool_name}/sync");
                s.checks.entry(key).or_default().last_ok = Some(super::now());
                Ok(())
            })?;
            array::open_rebuilt(&pool)?;
            super::mirror::open_array(state, &pool)?;
        }
    }
    state.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool_name) {
            replace_member_id(&mut p.disks, &old_id, &new.id);
        }
        s.disk_erased(&new.id);
        Ok(())
    })?;
    Ok(json!({ "pool": pool_name, "replaced": old_id, "with": new.id }))
}

/// The one leaf an upgrade replaces: the only device of the pool on the
/// old disk, a data device, with the pool's whole topology readable. The
/// old disk stays as it was afterwards, until the owner erases it.
fn upgrade_leaf(pool: &ManagedPool, old_by_id: &str) -> Result<Leaf, Refusal> {
    let all = super::layout::leaves(pool)?;
    let old = super::layout::parent_disk(old_by_id).map_err(|e| Refusal("plan-stale", e))?;
    let on_disk: Vec<&Leaf> = all.iter().filter(|l| l.disk == old).collect();
    upgrade_choice(&on_disk, old_by_id).cloned()
}

/// [`upgrade_leaf`] once the devices on the old disk are known.
pub fn upgrade_choice<'a>(on_disk: &[&'a Leaf], old_by_id: &str) -> Result<&'a Leaf, Refusal> {
    match on_disk {
        [leaf] if leaf.role == "data" => Ok(leaf),
        [] => Err(Refusal(
            "plan-stale",
            format!("the pool has nothing on {old_by_id}"),
        )),
        [leaf] => Err(Refusal(
            "request-invalid",
            format!(
                "{old_by_id} is a {} device; only data disks are upgraded",
                leaf.role
            ),
        )),
        _ => Err(Refusal(
            "request-invalid",
            format!(
                "{old_by_id} holds {} parts of the pool; an upgrade replaces a disk that is one",
                on_disk.len()
            ),
        )),
    }
}

/// Replaces a ZFS leaf: the new disk is claimed, checked against its review
/// and erased before anything else changes; an upgrade then turns on
/// autoexpand. A failure says what had already changed.
fn replace_zfs(
    pool: &ManagedPool,
    vdev: &str,
    new: &ImportDisk,
    reviewed: &Contents,
    upgrade: bool,
    progress: &ProgressFn,
) -> Result<(), Refusal> {
    let mut changes = Changes::default();
    progress("replacing");
    let prepared = super::erase::erase(&new.into(), reviewed)?;
    changes.done(format!("{} {} was erased", new.model, new.serial));
    if upgrade {
        run(
            "command-failed",
            "zpool",
            &["set", "autoexpand=on", &pool.name],
        )
        .map_err(|e| changes.fail(e))?;
        changes.done(format!("autoexpand was turned on for {}", pool.name));
    }
    super::erase::handoff(&[prepared], || {
        run(
            "replace-failed",
            "zpool",
            &["replace", "-f", &pool.name, vdev, &new.by_id],
        )
    })
    .map_err(|e| changes.fail(e))?;
    changes.done(format!("{} started replacing {vdev}", new.serial));
    progress("resilvering");
    run(
        "replace-failed",
        "zpool",
        &["wait", "-t", "resilver,replace", &pool.name],
    )
    .map_err(|e| changes.fail(e))?;
    let health = run(
        "command-failed",
        "zpool",
        &["list", "-H", "-o", "health", &pool.name],
    )
    .map_err(|e| changes.fail(e))?;
    if health.trim() != "ONLINE" {
        return Err(changes.fail(Refusal(
            "replace-failed",
            format!("after the resilver the pool is {}", health.trim()),
        )));
    }
    Ok(())
}

/// An empty disk, or the one an earlier attempt for the same pool left
/// unfinished.
fn can_take(role: &DiskRole, pool: &str) -> bool {
    match role {
        DiskRole::Empty => true,
        DiskRole::Unfinished { pool: p } => p == pool,
        _ => false,
    }
}

/// What replaces what in a btrfs mirror.
struct Replacing<'a> {
    old_id: &'a str,
    old_by_id: &'a str,
    new: &'a ImportDisk,
    reviewed: &'a Contents,
    /// The recovery key and passphrase of an encrypted pool.
    key: Option<(LockedString, Option<LockedString>)>,
}

/// The key the admin entered for this replacement, checked once more against
/// the disks that are left.
fn held_key(
    pool: &ManagedPool,
    old_id: &str,
    plan: &Value,
) -> Result<(LockedString, Option<LockedString>), Refusal> {
    let secret = super::encryption::PENDING_SECRETS.consume(
        plan["prepId"].as_str().unwrap_or_default(),
        plan["prepActor"].as_str().unwrap_or_default(),
        plan["prepSession"].as_str().unwrap_or_default(),
    )?;
    let passphrase = secret.passphrase.as_deref();
    pool_crypto::check_replace_keys(pool, old_id, &secret.recovery_key, passphrase)
}

/// Replaces a disk of a btrfs mirror. What is intended is saved first, and
/// the new list as soon as the new disk holds the data, so that a restart at
/// any point leaves a pool that can be opened or tried again.
fn replace_btrfs(
    state: &StateFiles,
    pool: &ManagedPool,
    r: &Replacing,
    progress: &ProgressFn,
) -> Result<(), Refusal> {
    super::mirror::close_read_only(state, pool)?;
    let sound = copied_before(state, pool, r)? || copy_and_check(state, pool, r, progress)?;
    progress("balancing");
    let doubled = super::mirror::two_copies(&pool.name);
    if !sound || !make_sound(&device(pool, &r.new.id, &r.new.by_id)) {
        let mut message = format!(
            "{} {} is part of {} now, but it returns errors. Replace it with another disk soon, and leave it connected until then",
            r.new.model, r.new.serial, pool.name
        );
        if let Err(e) = doubled {
            message += &format!(" ({})", e.1);
        }
        return Err(Refusal("replace-failed", message));
    }
    proven(state, &r.new.id)?;
    doubled?;
    super::mirror::copies_are_good(state, &pool.name)
}

/// Copies the pool to the new disk and saves the new list. `false` when the
/// new disk returns errors and the old one can't be used any more.
fn copy_and_check(
    state: &StateFiles,
    pool: &ManagedPool,
    r: &Replacing,
    progress: &ProgressFn,
) -> Result<bool, Refusal> {
    state.update_durable(|s| {
        s.disk_erased(&r.new.id);
        s.replacements.insert(
            r.new.id.clone(),
            super::mirror::Replacement {
                pool: pool.name.clone(),
                old: r.old_id.to_owned(),
                member: None,
                partition: String::new(),
            },
        );
        // Until it has been checked, whatever interrupts that.
        s.unproven.insert(r.new.id.clone(), pool.name.clone());
        Ok(())
    })?;
    let opened = !super::mounted_at(&format!("{POOL_ROOT}/{}", pool.name));
    // At start-up its unit would let btrfs go on with an interrupted copy.
    super::pools::remove_unit(&pool.name)?;
    let older = super::mirror::may_be_older(&state.durable(), pool, |id| id != r.old_id);
    let copied = if opened {
        super::mirror::open_for_rebuild(state, pool)
            .and_then(|()| mount_degraded(state, pool, r))
            .and_then(|()| match older {
                true => Ok(()),
                false => super::mirror::goes_on_without(state, pool, r.old_id),
            })
    } else {
        Ok(())
    }
    .and_then(|()| copy_btrfs(state, pool, r, progress));
    let copied = copied.and_then(|old_is_left| {
        let sound = make_sound(&device(pool, &r.new.id, &r.new.by_id));
        if sound || !old_is_left || !go_back(state, pool, r)? {
            return Ok(sound);
        }
        let mut message = format!(
            "{} {} returns errors, so {} uses the old disk again",
            r.new.model, r.new.serial, pool.name
        );
        if make_sound(&device(pool, r.old_id, r.old_by_id)) {
            proven(state, r.old_id)?;
        } else {
            message += ". The old disk returns errors too. Replace it with another disk soon, and leave it connected until then";
        }
        Err(Refusal("replace-failed", message))
    });
    if let Err(e) = &copied {
        if opened {
            super::mirror::close_after_rebuild(state, pool);
        } else if pool.encrypted {
            super::mirror::close_mappers(pool, &pool.luks_members);
        } else if let Err(e) = super::mirror::mount(state, pool) {
            tracing::warn!(pool = pool.name, %e, "the pool's mount unit");
        }
        tracing::warn!(pool = pool.name, %e, "a replacement");
        return copied;
    }
    super::mirror::finish(state, pool, r.old_id, &r.new.id, false)?;
    copied
}

/// What btrfs calls a disk of a pool: the disk, or its open encrypted device.
fn device(pool: &ManagedPool, id: &str, by_id: &str) -> String {
    match pool.luks_members.iter().find(|m| m.id == id) {
        Some(member) => format!("/dev/mapper/{}", member.mapper),
        None if pool.encrypted => super::mirror::contents(pool, id).unwrap_or_default(),
        None => by_id.to_owned(),
    }
}

/// The disk holds a good copy of everything.
fn proven(state: &StateFiles, disk: &str) -> Result<(), Refusal> {
    state.update_durable(|s| {
        s.unproven.remove(disk);
        Ok(())
    })
}

/// After a full check of a btrfs pool: one that found nothing proves its
/// disk. Otherwise the error counts start again for the next check.
pub fn checked(state: &StateFiles, pool: &str, clean: bool) {
    let durable = state.durable();
    let Some(pool) = durable.pools.iter().find(|p| p.name == pool) else {
        return;
    };
    let mut unproven = durable.unproven_disks(pool);
    // With two, a clean check can't tell which one files without checksums
    // are read from.
    let (Some(disk), None) = (unproven.next(), unproven.next()) else {
        return;
    };
    let device = if pool.encrypted {
        super::mirror::contents(pool, disk)
    } else {
        super::mirror::named(state, std::slice::from_ref(disk))
            .ok()
            .and_then(|names| names.into_iter().next())
    };
    let Some(device) = device else {
        return;
    };
    if !super::mirror::is_whole(pool) {
        // One dropped out meanwhile, so nothing is proven.
        return;
    }
    if clean && try_run("btrfs", &["device", "stats", "-c", &device]).is_some() {
        if let Err(e) = proven(state, disk) {
            tracing::error!(pool = pool.name, %e, "a checked disk");
        }
    } else {
        let _ = try_run("btrfs", &["device", "stats", "-z", &device]);
    }
}

/// Repairs what a new disk of a mounted pool missed and reads all of it once
/// more. Btrfs calls a copy done when one of two copies was written. `false`
/// when the disk still has errors.
fn make_sound(disk: &str) -> bool {
    let sound = || try_run("btrfs", &["device", "stats", "-c", disk]).is_some();
    let read = || try_run("btrfs", &["scrub", "start", "-B", disk]);
    if sound() {
        return true;
    }
    tracing::warn!(disk, "the new disk had errors, checking all of it");
    let _ = read();
    try_run("btrfs", &["device", "stats", "-z", disk]).is_some() && read().is_some() && sound()
}

/// Copies the pool back from a new disk with errors, reading the other disks,
/// to the old one, which was still in use. `true` once btrfs uses the old
/// one: its header alone doesn't say so, as btrfs may have failed to remove it
/// after the first copy.
fn go_back(state: &StateFiles, pool: &ManagedPool, r: &Replacing) -> Result<bool, Refusal> {
    let old = device(pool, r.old_id, r.old_by_id);
    let new = device(pool, &r.new.id, &r.new.by_id);
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let devid = |disk: &str| {
        let show = try_run("btrfs", &["filesystem", "show", "--raw", &path])?;
        btrfs_devid(&show, Some(disk))
    };
    let Some(id) = devid(&new) else {
        return Ok(false);
    };
    state.update_durable(|s| {
        s.unproven.insert(r.old_id.to_owned(), pool.name.clone());
        Ok(())
    })?;
    let args = super::mirror::replace_args(pool, &id, &old, &path, true)?;
    super::mirror::while_writable(pool, || try_run("btrfs", &args));
    if devid(&old).as_ref() != Some(&id) || devid(&new).is_some() {
        return Ok(false);
    }
    // The new disk isn't used again by itself, but can be erased.
    super::mirror::end_attempts(state, pool, r.old_id, r.old_id)?;
    Ok(true)
}

/// Whether an earlier copy to the same encrypted disk was complete, and only
/// the list wasn't saved. That shows once the disk is unlocked. The pool is
/// open then.
fn copied_before(state: &StateFiles, pool: &ManagedPool, r: &Replacing) -> Result<bool, Refusal> {
    let earlier = state.durable().replacements.remove(&r.new.id);
    let Some((recovery, _)) = &r.key else {
        return Ok(false);
    };
    let Some(member) = earlier
        .filter(|e| e.pool == pool.name && e.old == r.old_id)
        .and_then(|e| e.member)
    else {
        return Ok(false);
    };
    let open = |m: &LuksMember| pool_crypto::open_member(m, recovery);
    let done = PendingMappings::default().attach(&member, &open).is_ok()
        && super::mirror::has_taken_over(pool, &r.new.id);
    if done {
        super::mirror::open_encrypted(state, pool, &open, false)?;
    }
    Ok(done)
}

/// How far a mounted pool's replacement is, while it is copying.
pub fn btrfs_progress(path: &str) -> Option<String> {
    let status = try_run("btrfs", &["replace", "status", "-1", path])?;
    let done = status.split_once("% done")?.0.trim();
    Some(format!("Rebuild in progress, {done}% done"))
}

/// `true` when the old disk was still in use until now.
fn copy_btrfs(
    state: &StateFiles,
    pool: &ManagedPool,
    r: &Replacing,
    progress: &ProgressFn,
) -> Result<bool, Refusal> {
    let new = r.new;
    let path = format!("{POOL_ROOT}/{}", pool.name);
    let show = run(
        "command-failed",
        "btrfs",
        &["filesystem", "show", "--raw", &path],
    )?;
    let old_device = device(pool, r.old_id, r.old_by_id);
    let connected = !r.old_by_id.is_empty();
    // An encrypted device stays open when the disk under it is gone, and btrfs
    // then doesn't call the disk missing.
    let present = (connected || pool.encrypted) && Path::new(&old_device).exists();
    // Btrfs may have let go of it in an earlier attempt.
    let listed = present
        .then(|| btrfs_devid(&show, Some(&old_device)))
        .flatten();
    let old_is_left = connected && listed.is_some();
    let devid = listed
        .or_else(|| btrfs_devid(&show, None))
        .ok_or_else(|| Refusal("plan-stale", "btrfs does not list the old disk".into()))?;
    progress("replacing");
    // One that was interrupted before would make btrfs refuse every new one.
    super::mirror::cancel(&path)?;
    super::mirror::end_attempts(state, pool, r.old_id, &new.id)?;
    // The new disk can still be open from an earlier attempt.
    super::mirror::close_mappers(pool, &pool.luks_members);
    let avoid = !connected || state.durable().unproven.contains_key(r.old_id);
    let mut changes = Changes::default();
    let prepared = super::erase::erase(&new.into(), r.reviewed)?;
    changes.done(format!("{} {} was erased", new.model, new.serial));
    super::erase::handoff(&[prepared], || {
        let target = match &r.key {
            Some(key) => encrypt_new(state, pool, new, key)?,
            None => new.by_id.clone(),
        };
        let args = super::mirror::replace_args(pool, &devid, &target, &path, avoid)?;
        super::mirror::while_writable(pool, || run("replace-failed", "btrfs", &args))
    })
    .map_err(|e| changes.fail(e))?;
    // It also ends without an error when it was cancelled.
    if !super::mirror::has_taken_over(pool, &new.id) {
        return Err(changes.fail(Refusal(
            "replace-failed",
            format!("the copy to {} {} was stopped", new.model, new.serial),
        )));
    }
    Ok(old_is_left)
}

/// Encrypts the new disk like the pool's others and returns its open device.
fn encrypt_new(
    state: &StateFiles,
    pool: &ManagedPool,
    new: &ImportDisk,
    (recovery, passphrase): &(LockedString, Option<LockedString>),
) -> Result<String, Refusal> {
    let tpm = pool.tpm_auto_unlock && super::encryption::tpm_seal_preconditions().is_ok();
    // Saved first: if this is cut short, the disk is still known as the pool's.
    let member = LuksMember::new(&pool.name, &new.into());
    state.update_durable(|s| {
        if let Some(r) = s.replacements.get_mut(&new.id) {
            r.member = Some(member.clone());
        }
        Ok(())
    })?;
    pool_crypto::format_and_open_luks_member(
        &new.into(),
        &member,
        recovery,
        passphrase.as_deref(),
        tpm,
    )?;
    Ok(format!("/dev/mapper/{}", member.mapper))
}

/// Mounts a mirror that misses a disk, only for the replacement, from
/// exactly the disks that are left.
fn mount_degraded(state: &StateFiles, pool: &ManagedPool, r: &Replacing) -> Result<(), Refusal> {
    let old_id = r.old_id;
    let left: Vec<String> = pool
        .disks
        .iter()
        .filter(|d| *d != old_id)
        .cloned()
        .collect();
    super::mirror::clear_targets(pool, Some(&r.new.id));
    // A failing disk still helps when it is connected and can be read.
    let old = [old_id.to_owned()];
    let (left, failing) = match &r.key {
        Some((recovery, _)) => (
            unlock(pool, &left, recovery)?,
            unlock(pool, &old, recovery).unwrap_or_default(),
        ),
        None => (
            super::mirror::named(state, &left)?,
            super::mirror::named(state, &old).unwrap_or_default(),
        ),
    };
    let mount = |devices: &[String]| {
        super::mirror::forget()?;
        let options = format!("degraded,{}", super::mirror::OPTIONS);
        super::mirror::mount_directly(pool, &options, devices)
    };
    if !failing.is_empty() && mount(&[left.as_slice(), failing.as_slice()].concat()).is_ok() {
        return Ok(());
    }
    mount(&left)
}

/// Opens some of an encrypted pool's disks and returns their devices. They
/// are closed together with the pool.
pub(super) fn unlock(
    pool: &ManagedPool,
    disks: &[String],
    secret: &LockedString,
) -> Result<Vec<String>, Refusal> {
    let mut opened = PendingMappings::default();
    let mut devices = Vec::new();
    for member in pool.luks_members.iter().filter(|m| disks.contains(&m.id)) {
        opened.attach(member, &|m| pool_crypto::open_member(m, secret))?;
        devices.push(format!("/dev/mapper/{}", member.mapper));
    }
    opened.0.clear();
    Ok(devices)
}

fn replace_array(
    state: &StateFiles,
    pool: &ManagedPool,
    old_id: &str,
    new: &ImportDisk,
    reviewed: &Contents,
    passphrase: Option<&str>,
    progress: &ProgressFn,
) -> Result<ArrayDisk, Refusal> {
    let array_config = pool.array.as_ref().expect("an array");
    let (slot, old) =
        array_slot(pool, old_id).ok_or_else(|| Refusal("plan-stale", old_id.into()))?;
    let merged = format!("{POOL_ROOT}/{}", pool.name);
    // Before the array is closed: a refusal later would leave it closed.
    super::inventory::refuse_smart([new.id.as_str()])?;
    progress("replace-format");
    // Nothing may write to the old disk's place until it is rebuilt.
    super::mirror::close_array(state, pool)?;
    array::close(&old.mount)?;
    if old.encrypted {
        let _ = super::unraid::close(&old.mapper);
    }
    let label = if slot == "parity" {
        array::PARITY_LABEL
    } else {
        "array"
    };
    // Kept until everything is back: whatever interrupts this, the new disk
    // doesn't count as the old one, and the parity isn't updated from it.
    let first = state.durable().rebuilding_array(&pool.name).is_empty();
    let partition = array::partition_uuid()?;
    state.update_durable(|s| {
        s.disk_erased(&new.id);
        s.replacements.insert(
            new.id.clone(),
            super::mirror::Replacement {
                pool: pool.name.clone(),
                old: old_id.to_owned(),
                member: None,
                partition: partition.clone(),
            },
        );
        Ok(())
    })?;
    let prepared = array::prepare_disk(
        array_config,
        &new.into(),
        reviewed,
        &old.mount,
        label,
        &partition,
        passphrase,
    );
    let disk = match prepared {
        Ok(disk) => disk,
        // The array is as it was, unless an earlier attempt got further.
        Err(e) if first => {
            state.update_durable(|s| {
                s.replacements.remove(&new.id);
                Ok(())
            })?;
            if !old.encrypted
                && try_run("systemctl", &["start", &array::unit_name(&merged)?]).is_some()
            {
                super::mirror::open_array(state, pool)?;
            }
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    let unit_name = array::unit_name(&old.mount)?;
    let write_unit = |at_boot: bool| {
        super::pools::write_unit(
            &format!("/etc/systemd/system/{unit_name}"),
            &array::disk_unit(&array::device(&disk), &disk.mount, "xfs", at_boot),
        )?;
        run("command-failed", "systemctl", &["daemon-reload"])
    };
    // After a restart the new disk isn't mounted, and the array stays closed,
    // until everything is back.
    let _ = try_run("systemctl", &["disable", &unit_name]);
    if slot != "parity" {
        let _ = try_run("systemctl", &["disable", &array::unit_name(&merged)?]);
    }
    write_unit(false)?;
    run("command-failed", "sync", &["-f", "/etc/systemd/system"])?;
    run("mount-failed", "systemctl", &["start", &unit_name])?;
    if let Err(e) = rebuild_array(state, &pool.name, &slot, &disk, array_config, progress) {
        let _ = array::close(&disk.mount);
        if disk.encrypted {
            let _ = super::unraid::close(&disk.mapper);
        }
        return Err(e);
    }
    let encrypted = array_config
        .disks
        .iter()
        .chain(std::iter::once(&disk))
        .any(|d| d.encrypted);
    if !encrypted {
        write_unit(true)?;
        run("command-failed", "systemctl", &["reenable", &unit_name])?;
        run("command-failed", "sync", &["-f", "/etc/systemd/system"])?;
    }
    Ok(disk)
}

/// Brings the files of a disk back from the parity, or the parity itself.
/// Some files may not come back: what protected them was changed on another
/// disk since the last parity update. They are listed for the owner.
fn rebuild_array(
    state: &StateFiles,
    pool: &str,
    slot: &str,
    disk: &ArrayDisk,
    config: &super::state::ArrayConfig,
    progress: &ProgressFn,
) -> Result<(), Refusal> {
    let verify = || {
        array::mounted_disks(config)
            .try_for_each(|d| array::verify_mount(if d.mount == disk.mount { disk } else { d }))
    };
    verify()?;
    progress("replace-rebuild");
    let log = format!("/var/lib/enzimos-server-system/snapraid/fix-{slot}.log");
    // Written anew: an old one could speak for a rebuild that never ran.
    let _ = std::fs::remove_file(&log);
    let mut lost = Vec::new();
    let fixed = array::parity("rebuild-failed", &["-d", slot, "-l", &log, "fix"]);
    let said = std::fs::read(&log).unwrap_or_default();
    let said = String::from_utf8_lossy(&said);
    if let Err(e) = fixed {
        lost = lost_files(&said, slot).ok_or(e)?;
    }
    progress("replace-check");
    if lost.is_empty() {
        array::parity("rebuild-failed", &["-d", slot, "-a", "check"])?;
    }
    if slot != "parity" {
        share_rebuilt(&disk.mount)?;
    }
    progress("replace-sync");
    all_back(slot, &said, &lost)?;
    // After this SnapRAID has forgotten them.
    if !lost.is_empty() {
        health::keep_not_restored(state, pool, &lost)?;
    }
    verify()?;
    array::parity("parity-sync-failed", &["sync"])
}

/// Refuses when SnapRAID finds a file missing or different on the new disk
/// that the rebuild neither wrote nor gave up: it stopped early, also when it
/// doesn't say so, and the next parity update would forget the rest.
fn all_back(slot: &str, rebuild: &str, lost: &[String]) -> Result<(), Refusal> {
    let log = "/var/lib/enzimos-server-system/snapraid/rebuilt.log";
    let _ = std::fs::remove_file(log);
    let (_, text) = array::snapraid(&["-l", log, "diff"]);
    let said = std::fs::read(log).unwrap_or_default();
    match not_back(&String::from_utf8_lossy(&said), rebuild, slot, lost) {
        Some(0) => Ok(()),
        Some(count) => Err(Refusal(
            "rebuild-failed",
            format!("the rebuild stopped early: {count} files are not back yet"),
        )),
        None => Err(Refusal("rebuild-failed", health::last_lines(&text, 4))),
    }
}

/// How many files `snapraid diff` finds missing or different on a disk, apart
/// from the lost ones and those the rebuild finished. On a new disk it can take
/// another name of a hard-linked file for the file itself, and then calls every
/// name of it removed.
fn not_back(diff: &str, rebuild: &str, slot: &str, lost: &[String]) -> Option<usize> {
    if !diff.lines().any(|l| l.starts_with("summary:exit:")) {
        return None;
    }
    let start = format!("status:recovered:{slot}:");
    let back: std::collections::HashSet<String> = rebuild
        .lines()
        .filter_map(|l| l.strip_prefix(&start))
        .map(health::unescape)
        .collect();
    let starts = ["remove", "update"].map(|what| format!("scan:{what}:{slot}:"));
    let changed = diff.lines().filter_map(|line| {
        let rest = starts.iter().find_map(|start| line.strip_prefix(start))?;
        Some(health::unescape(rest.split(':').next()?))
    });
    Some(
        changed
            .filter(|file| !back.contains(file) && !lost.contains(file))
            .count(),
    )
}

/// The files SnapRAID could not bring back, when it went through everything
/// and could read every disk: trying again would bring back no more.
fn lost_files(log: &str, slot: &str) -> Option<Vec<String>> {
    let has = |line: &str| log.lines().any(|l| l == line);
    if !has("summary:exit:unrecoverable") || !has("summary:error_io:0") {
        return None;
    }
    let start = format!("status:unrecoverable:{slot}:");
    let mut lost: std::collections::BTreeSet<&str> =
        log.lines().filter_map(|l| l.strip_prefix(&start)).collect();
    // Another name of a lost file is lost with it. This is also written for
    // names that did come back.
    let start = format!("hardlink_error:{slot}:");
    let names = log.lines().filter_map(|line| {
        let mut parts = line.strip_prefix(&start)?.split(':');
        let name = parts.next()?;
        lost.contains(parts.next()?).then_some(name)
    });
    let names: Vec<&str> = names.collect();
    lost.extend(names);
    (!lost.is_empty()).then(|| lost.into_iter().map(health::unescape).collect())
}

/// SnapRAID keeps no owners or permissions, so `fix` recreates files as
/// root that the shares can't open. The rebuilt folders get the shares'
/// group, as new files on a share do.
fn share_rebuilt(mount: &str) -> Result<(), Refusal> {
    for entry in std::fs::read_dir(mount)
        .map_err(|e| Refusal("command-failed", format!("{mount}: {e}")))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !array::folder_name(&name) || !entry.path().is_dir() {
            continue;
        }
        let path = entry.path().to_string_lossy().into_owned();
        run(
            "command-failed",
            "chgrp",
            &["-R", super::shares::GROUP, &path],
        )?;
        run("command-failed", "chmod", &["-R", "g+rwX", &path])?;
        run(
            "command-failed",
            "find",
            &[&path, "-type", "d", "-exec", "chmod", "g+s", "{}", "+"],
        )?;
    }
    Ok(())
}

pub fn replace_member_id(disks: &mut Vec<String>, old_id: &str, new_id: &str) {
    for id in disks.iter_mut() {
        if id == old_id {
            *id = new_id.to_owned();
        }
    }
    let mut seen = std::collections::HashSet::new();
    disks.retain(|id| seen.insert(id.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEGRADED: &str = "  pool: tank
 state: DEGRADED
status: One or more devices could not be used because the label is missing or
\tinvalid.
config:

\tNAME                                                STATE     READ WRITE CKSUM
\ttank                                                DEGRADED     0     0     0
\t  mirror-0                                          DEGRADED     0     0     0
\t    /dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_ZA-part1  ONLINE       0     0     0
\t    5309481432837046519                             UNAVAIL      0     0     0  was /dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_ZB-part1

errors: No known data errors
";

    #[test]
    fn an_upgrade_replaces_only_a_disk_that_is_one_data_leaf() {
        let leaf = |role: &str, path: &str| Leaf {
            pool_guid: "1".into(),
            guid: "2".into(),
            role: role.into(),
            path: path.into(),
            disk: "sdb".into(),
        };
        let old = "/dev/disk/by-id/ata-OLD";
        let data = leaf("data", "/dev/disk/by-id/ata-OLD-part1");
        assert_eq!(upgrade_choice(&[&data], old).unwrap(), &data);
        // A disk that also holds a cache partition is more than the leaf.
        let cache = leaf("cache", "/dev/disk/by-id/ata-OLD-part2");
        let refused = upgrade_choice(&[&data, &cache], old).unwrap_err();
        assert!(refused.1.contains("holds 2 parts"), "{}", refused.1);
        let refused = upgrade_choice(&[&cache], old).unwrap_err();
        assert!(refused.1.contains("is a cache device"), "{}", refused.1);
        let gone = upgrade_choice(&[], old).unwrap_err();
        assert!(gone.1.contains("has nothing on"), "{}", gone.1);
    }

    #[test]
    fn zfs_takes_a_disk_that_holds_the_members_share() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let sizes = format!("tank\t1\n\tmirror-0\t{}\n", 71 * GIB);
        let gone = ["QEMU_QEMU_HARDDISK_ZB"];
        assert_eq!(
            zfs_needed(DEGRADED, &sizes, &gone, 512),
            Some(71 * GIB + 14 * 1024 * 1024 + 34 * 512)
        );
        let raidz = DEGRADED.replace("mirror-0", "raidz1-0");
        let sizes = format!("tank\t1\n\traidz1-0\t{}\n", 142 * GIB);
        assert_eq!(
            zfs_needed(&raidz, &sizes, &gone, 512),
            Some(71 * GIB + 14 * 1024 * 1024 + 34 * 512)
        );
        assert_eq!(
            zfs_needed(&raidz, &sizes, &gone, 4096),
            Some(71 * GIB + 80 * 1024 * 1024 + 34 * 4096)
        );
        assert_eq!(zfs_needed(DEGRADED, "tank\t1\n", &gone, 512), None);
    }

    #[test]
    fn needed_size_covers_mixed_array_parity_data_and_mirror_members() {
        use crate::storage::state::{ArrayConfig, ArrayDisk};
        use enzimos_server_protocol::{Disk, DiskHealth, DiskRole, PoolKind, PoolLayout};

        let storage_disk = |id: &str, size_bytes: u64| StorageDisk {
            disk: Disk {
                name: id.into(),
                id: id.into(),
                model: "Test".into(),
                serial: id.into(),
                size_bytes,
                rotational: true,
                transport: "sata".into(),
                health: DiskHealth::Good,
                health_notes: Vec::new(),
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role: DiskRole::Pool { pool: "arr".into() },
            by_id: String::new(),
            identity_shared: false,
            silent: false,
        };

        let array_disk = |id: &str, size_bytes: u64| ArrayDisk {
            id: id.into(),
            by_id: String::new(),
            filesystem: "xfs".into(),
            size_bytes,
            mount: String::new(),
            encrypted: false,
            key: String::new(),
            mapper: String::new(),
        };

        let array_pool = ManagedPool {
            name: "arr".into(),
            kind: PoolKind::Array,
            layout: PoolLayout::Independent,
            disks: vec!["p0".into(), "d1".into(), "d2".into()],
            uuid: String::new(),
            datasets: Vec::new(),
            array: Some(ArrayConfig {
                source: "unraid".into(),
                disks: vec![
                    array_disk("d1", 2_000_000_000_000),
                    array_disk("d2", 4_000_000_000_000),
                ],
                parity_mode: "snapraid".into(),
                parity_disk: Some(array_disk("p0", 4_000_000_000_000)),
            }),
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        };
        let inventory = vec![
            storage_disk("d1", 2_000_000_000_000),
            storage_disk("d2", 4_000_000_000_000),
        ];

        assert_eq!(
            needed_size(&array_pool, "p0", None, &inventory, 512),
            4_000_000_000_000
        );
        assert!(3_999_999_999_999 < needed_size(&array_pool, "p0", None, &inventory, 512));
        assert_eq!(
            needed_size(&array_pool, "d1", None, &inventory, 512),
            2_000_000_000_000
        );

        let mirror_pool = ManagedPool {
            name: "mir".into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Mirror,
            disks: vec!["m1".into(), "m2".into(), "m3".into()],
            uuid: String::new(),
            datasets: Vec::new(),
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        };
        let m_inv = vec![
            storage_disk("m1", 2_000_000_000_000),
            storage_disk("m2", 4_000_000_000_000),
        ];
        assert_eq!(
            needed_size(&mirror_pool, "m3", None, &m_inv, 512),
            2_000_000_000_000
        );
        assert_eq!(
            needed_size(&mirror_pool, "m2", Some(&m_inv[1]), &m_inv, 512),
            4_000_000_000_000
        );
    }
}
