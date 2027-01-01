//! Which disks belong to VMs, remembered with the storage state: storage must
//! leave them alone also while a VM's own settings can't be read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use enzimos_server_protocol::{
    DiskRole, PoolKind, StorageDisk, VmConfig, VmDiskSource, VmPci, VmState,
};
use enzimos_server_vms::layout::VmPaths;
use enzimos_server_vms::passthrough;
use serde_json::{Value, json};

use super::{Vms, ops, trust};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::storage::state::{Durable, StateFiles, VmDisks};
use crate::storage::{inventory, param_str};

pub fn gather(durable: &Durable) -> Result<Vec<StorageDisk>, Refusal> {
    let mut durable = durable.clone();
    durable.vm_disks.clear();
    inventory::gather(&durable)
}

// A refresh must never replace a reservation with the still-visible old config.
static PUBLISH: Mutex<u64> = Mutex::new(0);

pub(super) fn warning(
    storage: &StateFiles,
    config: &VmConfig,
    old: Option<&VmConfig>,
) -> Result<Option<String>, Refusal> {
    let next = claim(config);
    let previous = old.map(claim).unwrap_or_default();
    if next.disks.is_subset(&previous.disks)
        && next.pci.is_subset(&previous.pci)
        && next.usb.keys().all(|key| previous.usb.contains_key(key))
    {
        return Ok(None);
    }
    storage.durable_checked()?.vm_warning()
}

fn claim(c: &VmConfig) -> VmDisks {
    VmDisks {
        vm: c.name.clone(),
        uuid: c.uuid.clone(),
        devices: c.pci.clone(),
        pool: c.pool.clone(),
        disks: c
            .disks
            .iter()
            .filter_map(|d| match &d.source {
                VmDiskSource::Physical { disk_id, .. } => Some(disk_id.clone()),
                VmDiskSource::Volume { .. } => None,
            })
            .collect(),
        pci: c.pci.iter().map(at_address).collect(),
        usb: c
            .usb
            .iter()
            .map(|u| {
                (
                    usb_key(&u.vendor_id, &u.product_id, &u.serial, &u.port),
                    BTreeSet::new(),
                )
            })
            .collect(),
        ..Default::default()
    }
}

// As in UsbMatcher, a serial wins over a port, then vendor/product alone.
fn usb_key(vendor: &str, product: &str, serial: &str, port: &str) -> String {
    let selector = if !serial.is_empty() {
        format!("serial:{serial}")
    } else {
        format!("port:{port}")
    };
    format!("usb:{vendor}:{product}:{selector}")
}

pub(crate) fn controllers(given: &[VmDisks], disk: &str) -> Result<BTreeSet<String>, Refusal> {
    controllers_at(std::path::Path::new("/"), given, disk)
}

fn controllers_at(
    root: &std::path::Path,
    given: &[VmDisks],
    disk: &str,
) -> Result<BTreeSet<String>, Refusal> {
    let unknown = |why: String| {
        Refusal(
            "host-unknown",
            format!("Cannot check the devices behind {disk}: {why}"),
        )
    };
    let mut keys = if given.iter().any(|v| !v.pci.is_empty()) {
        enzimos_server_vms::host::disk_controllers(root, disk).map_err(unknown)?
    } else {
        BTreeSet::new()
    };
    if given.iter().any(|v| !v.usb.is_empty()) {
        let path = std::fs::canonicalize(root.join("sys/block").join(disk))
            .map_err(|e| unknown(e.to_string()))?;
        // A USB interface (e.g. 1-4.2:1.0) is below its device (1-4.2),
        // including on hubs. Read the device nearest the disk.
        if let Some(bus) = path.ancestors().find_map(|p| {
            let (port, _) = p.file_name()?.to_str()?.split_once(':')?;
            let parent = p.parent()?;
            (port.contains('-') && parent.file_name()? == port).then_some(parent)
        }) {
            let read = |key: &str| {
                std::fs::read_to_string(bus.join(key))
                    .map(|s| s.trim().to_ascii_lowercase())
                    .map_err(|e| unknown(e.to_string()))
            };
            let vendor = read("idVendor")?;
            let product = read("idProduct")?;
            let port = bus.file_name().unwrap_or_default().to_string_lossy();
            keys.insert(usb_key(&vendor, &product, "", &port));
            keys.insert(usb_key(&vendor, &product, "", ""));
            match std::fs::read_to_string(bus.join("serial")) {
                Ok(serial) => {
                    keys.insert(usb_key(&vendor, &product, serial.trim(), ""));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(unknown(e.to_string())),
            }
        }
    }
    Ok(keys)
}

pub(super) fn known_encrypted_usb(
    state: &Durable,
    id: &str,
    keys: &BTreeSet<String>,
    role: &DiskRole,
) -> bool {
    matches!(role, DiskRole::Unknown { reason } if reason == inventory::ENCRYPTED)
        && state.vm_disks.iter().any(|v| {
            v.usb
                .iter()
                .any(|(key, ids)| keys.contains(key) && ids.contains(id))
        })
}

fn present(
    durable: &Durable,
    given: &[VmDisks],
) -> Result<Vec<(String, BTreeSet<String>)>, Refusal> {
    if given.iter().all(|v| v.pci.is_empty() && v.usb.is_empty()) {
        return Ok(Vec::new());
    }
    gather(durable)?
        .into_iter()
        .map(|d| {
            let mut keys = controllers(given, &d.disk.name)?;
            // A selector alone is no proof that an encrypted disk was
            // previously handed over. Only learn eligible USB media.
            if !matches!(d.role, DiskRole::Empty | DiskRole::PlainData { .. }) {
                keys.retain(|key| !key.starts_with("usb:"));
            }
            if (d.identity_shared || d.disk.id.starts_with("name-"))
                && given
                    .iter()
                    .any(|v| !v.pci.is_disjoint(&keys) || v.usb.keys().any(|k| keys.contains(k)))
            {
                return Err(Refusal(
                    "disk-unavailable",
                    format!("{} has no unique stable identity", d.disk.name),
                ));
            }
            Ok((d.disk.id, keys))
        })
        .collect()
}

/// Save both the previous and proposed claims before making a config visible.
/// A failed publish leaves both protected until a successful rescan.
pub(super) fn publish(
    storage: &StateFiles,
    config: &VmConfig,
    write: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut revision = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    *revision = revision.wrapping_add(1);
    let durable = storage.durable_checked()?;
    let given = [claim(config)];
    if durable
        .vm_disks
        .iter()
        .any(|v| v.vm == config.name && v.pool != config.pool)
    {
        return Err(Refusal(
            "name-taken",
            format!("{} owns devices on another pool", config.name),
        ));
    }
    let seen = present(&durable, &given)?;
    if !given[0].disks.is_empty()
        || seen.iter().any(|(_, keys)| {
            !keys.is_disjoint(&given[0].pci) || given[0].usb.keys().any(|k| keys.contains(k))
        })
    {
        durable.require_vm_scan()?;
    }
    let owner = &given[0];
    let free = |id: &str, keys: &BTreeSet<String>| {
        if let Some(v) = durable
            .vms_of(id, keys)
            .find(|v| v.vm != owner.vm || v.pool != owner.pool)
        {
            return Err(Refusal(
                "disk-in-use",
                format!("{id} belongs to {} on {}", v.vm, v.pool),
            ));
        }
        Ok(())
    };
    for id in &owner.disks {
        free(id, &BTreeSet::new())?;
    }
    for (id, keys) in &seen {
        if !owner.pci.is_disjoint(keys) || owner.usb.keys().any(|k| keys.contains(k)) {
            free(id, keys)?;
        }
    }
    let old = &durable.vm_disks;
    let now = merge(old, &given, &seen, |_| false);
    reserve_and_write(storage, old, &now, write)
}

fn reserve_and_write(
    storage: &StateFiles,
    old: &[VmDisks],
    now: &[VmDisks],
    write: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut reserved = old.to_vec();
    for v in now {
        if !reserved.contains(v) {
            reserved.push(v.clone());
        }
    }
    replace(storage, old, &reserved)?;
    write()?;
    replace(storage, &reserved, now)
}

fn replace(storage: &StateFiles, old: &[VmDisks], now: &[VmDisks]) -> Result<(), Refusal> {
    if old == now {
        return Ok(());
    }
    storage.update_durable(|state| {
        if state.vm_disks != old {
            return Err(Refusal(
                "plan-stale",
                "The disks assigned to virtual machines changed. Try again.".into(),
            ));
        }
        state.vm_disks = now.to_vec();
        Ok(())
    })
}

fn complete(pool: &crate::storage::state::ManagedPool, given: &[VmDisks]) -> bool {
    let mounted = || crate::storage::pool_mounted(&pool.name);
    if !mounted() {
        return false;
    }
    // A failed findmnt must not look like a Btrfs home with no VMs.
    let names = match pool.kind {
        PoolKind::Btrfs => super::on_pool::in_folder(
            &std::path::Path::new(crate::storage::POOL_ROOT).join(&pool.name),
        ),
        _ => super::on_pool::on(pool),
    };
    names.is_ok_and(|found| {
        found
            .vms
            .iter()
            .all(|name| given.iter().any(|g| g.pool == pool.name && g.vm == *name))
    }) && mounted()
}

pub(super) fn remember(storage: &StateFiles) -> Result<(), Refusal> {
    // Never hold the publication lock while scanning possibly offline pools.
    let before = *PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    let durable = storage.durable_checked()?;
    let given: Vec<_> = Vms::system(storage.clone())
        .configs()
        .iter()
        .map(|(c, _)| claim(c))
        .collect();
    let homes = storage.workloads_checked()?;
    let smart = crate::storage::smart_pools::workloads::vm_homes()?;
    let unavailable = smart.is_none();
    let smart = smart.unwrap_or_default();
    let configured = |name: &str| {
        homes.pools.iter().any(|p| p.name == name)
            || durable.leaving.iter().any(|l| l.pool.name == name)
            || smart.contains(name)
            || (crate::storage::smart_pools::workloads::is_alias(name) && unavailable)
    };
    let mut pending = durable
        .pending_vm_pools
        .clone()
        .unwrap_or_else(|| smart.clone());
    pending.retain(|name| configured(name));
    if durable.pending_vm_pools.is_none() || !pending.is_empty() {
        if durable.pending_vm_pools.is_none() {
            pending.extend(
                homes
                    .pools
                    .iter()
                    .filter(|p| super::holds_vms(p.kind))
                    .map(|p| p.name.clone()),
            );
        }
        for p in &homes.pools {
            if pending.contains(&p.name) && complete(p, &given) {
                pending.remove(&p.name);
            }
        }
    }
    // Also learn newly connected drives of previously scanned, locked homes.
    let gone = |v: &VmDisks| {
        // Retry cleanup after a failed deletion write. A missing mount or
        // failed ZFS query is never evidence that a VM was deleted.
        let Some(pool) = homes.pools.iter().find(|p| p.name == v.pool) else {
            return !configured(&v.pool);
        };
        trust::root_state(&v.pool) == trust::Root::Trusted
            && std::fs::symlink_metadata(trust::root_dir(&v.pool).join(&v.vm))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            && super::on_pool::on(pool).is_ok_and(|found| !found.vms.contains(&v.vm))
            && crate::storage::pool_mounted(&v.pool)
    };
    let all = merge(&durable.vm_disks, &given, &[], gone);
    let seen = present(&durable, &all)?;
    let mut now = merge(&all, &all, &seen, |_| false);
    // A previous release may have enrolled this disk while ignoring
    // the side file. Pool membership wins over a remembered assignment.
    if !now.is_empty() {
        let mut owned: BTreeSet<_> = durable
            .pools
            .iter()
            .flat_map(|p| p.disks.iter().cloned())
            .collect();
        if let Some(store) = inventory::smart_store()? {
            owned.extend(store.active_members()?);
        }
        for id in owned {
            let mut keys = seen
                .iter()
                .find(|(i, _)| i == &id)
                .map(|(_, k)| k.clone())
                .unwrap_or_default();
            for v in &now {
                keys.extend(
                    v.by_controller
                        .iter()
                        .chain(&v.usb)
                        .filter(|(_, ids)| ids.contains(&id))
                        .map(|(k, _)| k.clone()),
                );
            }
            take(&mut now, &all, &id, &keys);
        }
    }
    let mut revision = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    let stale = || {
        Refusal(
            "plan-stale",
            "VM settings changed during the scan. Try again.".into(),
        )
    };
    if before != *revision {
        return Err(stale());
    }
    if durable.vm_disks == now && durable.pending_vm_pools.as_ref() == Some(&pending) {
        return Ok(());
    }
    *revision = revision.wrapping_add(1);
    storage.update_durable(|state| {
        if state.vm_disks != durable.vm_disks
            || state.pools != durable.pools
            || state.pending_vm_pools != durable.pending_vm_pools
        {
            return Err(stale());
        }
        state.vm_disks = now;
        state.pending_vm_pools = Some(pending);
        Ok(())
    })
}

/// Whether the VM's settings can't be read now, so nobody can take a disk out of it.
pub fn away(v: &VmDisks) -> bool {
    let paths = VmPaths::new(PoolKind::Btrfs, &v.pool, &v.vm);
    trust::root_state(&v.pool) != trust::Root::Trusted
        || super::effective_config(&paths, || trust::read_config(&paths)).is_err()
}

/// [`away`] for showing it: a disk that doesn't answer can hold up the VM's
/// settings, and then this says what was seen last.
pub fn away_last_seen(v: &VmDisks) -> bool {
    type Key = (String, String);
    static LOOKING: Mutex<BTreeSet<Key>> = Mutex::new(BTreeSet::new());
    static SEEN: Mutex<BTreeMap<Key, bool>> = Mutex::new(BTreeMap::new());
    fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }
    let key = (v.vm.clone(), v.pool.clone());
    if held(&LOOKING).insert(key.clone()) {
        let (done, wait) = std::sync::mpsc::channel();
        let (v, key) = (v.clone(), key.clone());
        std::thread::spawn(move || {
            let away = away(&v);
            held(&SEEN).insert(key.clone(), away);
            held(&LOOKING).remove(&key);
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(Duration::from_millis(300));
    }
    held(&SEEN).get(&key).copied().unwrap_or(false)
}

/// [`remember`] on its own, so that a pool that doesn't answer holds up nothing else.
pub fn remember_soon(storage: &StateFiles) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let storage = storage.clone();
    std::thread::spawn(move || {
        if let Err(e) = remember(&storage) {
            tracing::error!(%e, "could not note the disks of the VMs");
        }
        RUNNING.store(false, Ordering::Release);
    });
}

/// Forgets the VMs of deleted pools.
pub fn forget(storage: &StateFiles, deleted: impl Fn(&str) -> bool) {
    if let Err(e) = free(storage, deleted, |_| {}) {
        tracing::error!(%e, "could not forget the disks of deleted VMs");
    }
}

/// Gives back the disks of the VMs of deleted pools, and makes another change with it.
pub(crate) fn free(
    storage: &StateFiles,
    deleted: impl Fn(&str) -> bool,
    change: impl FnOnce(&mut Durable),
) -> Result<(), Refusal> {
    let mut revision = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    *revision = revision.wrapping_add(1);
    storage.update_durable(|s| {
        s.vm_disks.retain(|v| !deleted(&v.pool));
        if let Some(pending) = &mut s.pending_vm_pools {
            pending.retain(|p| !deleted(p));
        }
        change(s);
        Ok(())
    })
}

/// Destruction has succeeded. Never report that it failed because bookkeeping
/// needs a retry, and never retry against a newly published VM of the same name.
pub(super) fn deleted(storage: &StateFiles, config: &VmConfig) {
    let mut revision = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
    *revision = revision.wrapping_add(1);
    if let Err(e) = storage.update_durable(|s| {
        s.vm_disks
            .retain(|v| v.pool != config.pool || v.vm != config.name);
        Ok(())
    }) {
        tracing::warn!(%e, "deleted VM disks remain reserved until the next scan");
    }
}

/// `vm-disk-free`: `{disk}`. Takes a disk from a VM whose settings can't be read, because its
/// pool is lost or its files are damaged: nobody can take the disk out of such a VM. If the VM
/// can be read again later, the disk is its own again.
pub struct VmDiskFree(pub Vms);

impl VmDiskFree {
    /// The disk, with the VMs it is taken from.
    fn check(&self, id: &str) -> Result<(StorageDisk, Vec<VmDisks>), Refusal> {
        let durable = self.0.storage.durable_checked()?;
        let disk = inventory::gather(&durable)?
            .into_iter()
            .find(|d| d.disk.id == id)
            .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
        if disk.identity_shared {
            return Err(Refusal(
                "disk-unavailable",
                format!("More than one disk has the identity {id}."),
            ));
        }
        let controllers = durable.controllers(&disk.disk.name)?;
        let vms: Vec<VmDisks> = durable.vms_of(id, &controllers).cloned().collect();
        if !matches!(disk.role, DiskRole::Vm { .. }) || vms.is_empty() {
            return Err(Refusal(
                "request-invalid",
                "this disk isn't given to a VM".into(),
            ));
        }
        if let Some(v) = vms.iter().find(|v| !away(v)) {
            return Err(Refusal(
                "disk-in-use",
                format!(
                    "the VM {} can be opened; take the disk out of it there",
                    v.vm
                ),
            ));
        }
        let states = self.0.try_states().ok_or_else(|| {
            Refusal(
                "vm-state-unknown",
                "cannot tell whether the VM is running".into(),
            )
        })?;
        if let Some(v) = vms.iter().find(|v| {
            states
                .get(&v.vm)
                .is_some_and(|s| !matches!(s, VmState::Stopped | VmState::Crashed))
        }) {
            return Err(Refusal(
                "disk-in-use",
                format!("the VM {} is still running", v.vm),
            ));
        }
        Ok((disk, vms))
    }
}

fn owner_names(vms: &[VmDisks]) -> Vec<String> {
    vms.iter()
        .map(|v| format!("{} on the pool {}", v.vm, v.pool))
        .collect()
}

impl Provider for VmDiskFree {
    fn name(&self) -> &'static str {
        "vm-disk-free"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (disk, vms) = self.check(param_str(params, "disk")?)?;
        let names = owner_names(&vms);
        Ok(json!({
            "vm": { "name": vms[0].vm, "action": "disk-free" },
            "disk": disk.disk.id,
            "from": names,
            "changes": [format!("Take {} {} from the VM {}", disk.disk.model, disk.disk.serial, names.join(" and "))],
            "warnings": ["Nothing on the disk changes now. Afterwards it can be erased or used for something else. If the VM comes back, the disk belongs to it again."],
        }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let this = Self(self.0.clone());
        ops::blocking(move || {
            let id = param_str(&plan, "disk")?;
            let before = *PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
            let (disk, vms) = this.check(id)?;
            let revision = PUBLISH.lock().unwrap_or_else(PoisonError::into_inner);
            if before != *revision || plan["from"] != json!(owner_names(&vms)) {
                return Err(Refusal(
                    "plan-stale",
                    "The VM assignment changed. Review it again.".into(),
                ));
            }
            let controllers = this
                .0
                .storage
                .durable_checked()?
                .controllers(&disk.disk.name)?;
            this.0.storage.update_durable(|s| {
                if !s.vms_of(id, &controllers).eq(vms.iter()) {
                    return Err(Refusal(
                        "plan-stale",
                        "The VM assignment changed. Review it again.".into(),
                    ));
                }
                take(&mut s.vm_disks, &vms, id, &controllers);
                Ok(())
            })?;
            Ok(json!({ "disk": id }))
        })
    }
}

// Removing a lost Smart Pool folder must name even VMs with only virtual disks.
fn remember_vm(v: &VmDisks) -> bool {
    crate::storage::smart_pools::workloads::is_alias(&v.pool)
        || !v.disks.is_empty()
        || !v.pci.is_empty()
        || !v.behind.is_empty()
        || !v.usb.is_empty()
}

/// Takes the disk `id` behind `controllers` from the VMs `from`.
fn take(all: &mut Vec<VmDisks>, from: &[VmDisks], id: &str, controllers: &BTreeSet<String>) {
    for v in all
        .iter_mut()
        .filter(|v| from.iter().any(|f| f.vm == v.vm && f.pool == v.pool))
    {
        v.disks.remove(id);
        v.behind.remove(id);
        for (addr, ids) in &mut v.by_controller {
            ids.remove(id);
            if controllers.contains(addr) {
                v.disks.extend(ids.iter().cloned());
            }
        }
        v.by_controller
            .retain(|addr, _| !controllers.contains(addr));
        // Releasing one LUN must not release its absent siblings.
        for (key, ids) in &mut v.usb {
            ids.remove(id);
            if controllers.contains(key) {
                v.disks.extend(ids.iter().cloned());
            }
        }
        v.usb.retain(|key, _| !controllers.contains(key));
        v.pci.retain(|a| !controllers.contains(a));
    }
    all.retain(remember_vm);
}

/// A device's address while the chosen device is there. Marked otherwise, so
/// that the disk of whatever has the address now isn't taken for the VM's.
fn at_address(p: &VmPci) -> String {
    let now = enzimos_server_vms::host::pci_identity(std::path::Path::new("/"), &p.address);
    if p.path.is_empty()
        || now.path.is_empty()
        || now.vendor_id.is_empty()
        || now.device_id.is_empty()
        || passthrough::same(p, &now)
    {
        p.address.clone()
    } else {
        format!("{MOVED}{}", p.address)
    }
}

const MOVED: &str = "moved:";

fn merge(
    old: &[VmDisks],
    given: &[VmDisks],
    present: &[(String, BTreeSet<String>)],
    removed: impl Fn(&VmDisks) -> bool,
) -> Vec<VmDisks> {
    let same = |a: &VmDisks, b: &VmDisks| a.vm == b.vm && a.pool == b.pool;
    let mut out: Vec<VmDisks> = old
        .iter()
        .filter(|o| !given.iter().any(|g| same(o, g)) && !removed(o))
        .cloned()
        .collect();
    for g in given {
        let mut now = g.clone();
        now.by_controller.clear();
        for address in &g.pci {
            let key = address.trim_start_matches(MOVED);
            let mut ids: BTreeSet<_> = present
                .iter()
                .filter(|(_, controllers)| controllers.contains(address))
                .map(|(id, _)| id.clone())
                .collect();
            for o in old
                .iter()
                .filter(|o| same(o, g) && (o.uuid.is_empty() || o.uuid == g.uuid))
            {
                if let Some(previous) = o.by_controller.get(key) {
                    ids.extend(previous.iter().cloned());
                } else if o.by_controller.is_empty()
                    && o.pci.iter().any(|a| a.trim_start_matches(MOVED) == key)
                {
                    // Older records lack provenance. Keep them conservatively.
                    ids.extend(o.behind.iter().cloned());
                }
            }
            now.by_controller.insert(key.to_owned(), ids);
        }
        now.behind = now.by_controller.values().flatten().cloned().collect();
        for o in old
            .iter()
            .filter(|o| same(o, g) && (o.uuid.is_empty() || o.uuid == g.uuid))
        {
            for (key, ids) in &mut now.usb {
                if let Some(previous) = o.usb.get(key) {
                    ids.extend(previous.iter().cloned());
                }
            }
        }
        for (key, ids) in &mut now.usb {
            ids.extend(
                present
                    .iter()
                    .filter(|(_, keys)| keys.contains(key))
                    .map(|(id, _)| id.clone()),
            );
        }
        out.push(now);
    }
    out.retain(remember_vm);
    out.sort_by(|a, b| (&a.vm, &a.pool).cmp(&(&b.vm, &b.pool)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_ownership_is_durable_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state");
        let storage = StateFiles::new(&file, dir.path().join("runtime"));
        let claim = |id: &str| VmDisks {
            vm: "desk".into(),
            pool: "fast".into(),
            disks: [id.to_owned()].into(),
            ..Default::default()
        };
        let old = [claim("first")];
        let next = [claim("second")];
        replace(&storage, &[], &old).unwrap();
        let both = [old[0].clone(), next[0].clone()];
        assert!(
            reserve_and_write(&storage, &old, &next, || {
                assert_eq!(storage.durable_checked()?.vm_disks, both);
                Err(Refusal("failed", "write".into()))
            })
            .is_err()
        );
        assert_eq!(storage.durable_checked().unwrap().vm_disks, both);
        reserve_and_write(&storage, &both, &next, || Ok(())).unwrap();
        assert_eq!(storage.durable_checked().unwrap().vm_disks, next);
        std::fs::write(&file, "{").unwrap();
        assert!(reserve_and_write(&storage, &old, &next, || panic!("published")).is_err());
        a_vms_disks_stay_its_own_until_it_gives_them_up();
    }

    fn a_vms_disks_stay_its_own_until_it_gives_them_up() {
        let set = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
        let vm = |disks: &[&str], pci: &[&str]| VmDisks {
            vm: "desk".into(),
            pool: "fast".into(),
            disks: set(disks),
            pci: set(pci),
            ..VmDisks::default()
        };
        let ssd = [("ssd".to_owned(), set(&["0000:04:00.0"]))];
        let given = vm(&["hdd"], &["0000:04:00.0"]);
        let both = vm(&[], &["gpu", "0000:04:00.0"]);
        let with_gpu = merge(&[], &[both], &ssd, |_| false);
        assert!(
            merge(&with_gpu, &[vm(&[], &["gpu"])], &[], |_| false)[0]
                .behind
                .is_empty()
        );
        let known = merge(&[], std::slice::from_ref(&given), &ssd, |_| false);
        assert_eq!(known[0].behind, set(&["ssd"]));
        let second = [("other".to_owned(), set(&["0000:04:00.0"]))];
        let refreshed = merge(&known, std::slice::from_ref(&given), &second, |_| false);
        assert_eq!(refreshed[0].behind, set(&["ssd", "other"]));
        let mut usb = vm(&[], &[]);
        let key = usb_key("1234", "0001", "abc", "");
        usb.usb.insert(key.clone(), BTreeSet::new());
        let root = tempfile::tempdir().unwrap();
        let port = root.path().join("sys/devices/usb1/1-4/1-4.2");
        let device = port.join("1-4.2:1.0/host1/block/sdb");
        std::fs::create_dir_all(&device).unwrap();
        std::fs::create_dir_all(root.path().join("sys/block")).unwrap();
        std::os::unix::fs::symlink(&device, root.path().join("sys/block/sdb")).unwrap();
        let probe = || controllers_at(root.path(), std::slice::from_ref(&usb), "sdb");
        assert!(probe().is_err());
        for (attr, value) in [
            ("idVendor", "1234"),
            ("idProduct", "0001"),
            ("serial", "abc"),
        ] {
            std::fs::write(port.join(attr), value).unwrap();
        }
        let keys = probe().unwrap();
        assert!(keys.contains(&key));
        let attached = merge(
            &[],
            std::slice::from_ref(&usb),
            &[("drive".into(), keys)],
            |_| false,
        );
        assert!(attached[0].usb[&key].contains("drive"));
        assert_eq!(merge(&attached, &[usb], &[], |_| false), attached);
        let stopped = Durable {
            vm_disks: attached,
            ..Default::default()
        };
        assert!(stopped.vms_of("drive", &set(&[])).next().is_some());
        assert!(stopped.vm_disks[0].all().any(|id| id == "drive"));

        let encrypted = DiskRole::Unknown {
            reason: inventory::ENCRYPTED.into(),
        };
        assert!(known_encrypted_usb(
            &stopped,
            "drive",
            &set(&[&key]),
            &encrypted
        ));
        assert!(!known_encrypted_usb(
            &stopped,
            "new",
            &set(&[&key]),
            &encrypted
        ));
        assert!(!known_encrypted_usb(
            &stopped,
            "drive",
            &set(&["other"]),
            &encrypted
        ));
        assert!(!known_encrypted_usb(
            &stopped,
            "drive",
            &set(&[&key]),
            &DiskRole::System
        ));

        assert_eq!(merge(&known, &[given], &[], |_| false), known);
        let mut lost = merge(&known, &[], &[], |_| false);
        assert_eq!(lost, known);

        let state = Durable {
            vm_disks: known.clone(),
            ..Durable::default()
        };
        let of = |id: &str, at: &[&str]| state.vms_of(id, &set(at)).next().is_some();
        assert!(of("hdd", &[]) && of("ssd", &[]) && of("new", &["0000:04:00.0"]));
        assert!(!of("new", &["0000:05:00.0"]));

        let other = [("server".to_owned(), set(&["0000:04:00.0"]))];
        let shifted = merge(
            &known,
            &[vm(&["hdd"], &["moved:0000:04:00.0"])],
            &other,
            |_| false,
        );
        assert_eq!(shifted[0].behind, set(&["ssd"]));

        let moved = merge(&known, &[vm(&[], &["0000:05:00.0"])], &[], |_| false);
        assert!(moved[0].behind.is_empty() && moved[0].disks.is_empty());
        assert!(merge(&known, &[vm(&[], &[])], &[], |_| false).is_empty());
        assert!(merge(&known, &[], &[], |_| true).is_empty());

        let from = lost.clone();
        take(&mut lost, &from, "ssd", &set(&["0000:04:00.0"]));
        assert!(lost[0].pci.is_empty() && lost[0].behind.is_empty());
        assert_eq!(lost[0].disks, set(&["hdd"]));
        take(&mut lost, &from, "hdd", &set(&[]));
        assert!(lost.is_empty());
    }
}
