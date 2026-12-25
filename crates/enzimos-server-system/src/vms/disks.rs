//! Which disks belong to VMs, remembered with the storage state: storage must
//! leave them alone also while a VM's own settings can't be read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use enzimos_server_protocol::{DiskRole, PoolKind, StorageDisk, VmDiskSource, VmPci, VmState};
use enzimos_server_vms::layout::VmPaths;
use enzimos_server_vms::passthrough;
use serde_json::{Value, json};

use super::{Vms, ops, trust};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::storage::state::{Durable, StateFiles, VmDisks};
use crate::storage::{inventory, param_str, try_run};

/// The disks with what is on them, whoever they are given to.
pub fn gather(durable: &Durable) -> Result<Vec<StorageDisk>, Refusal> {
    let mut durable = durable.clone();
    durable.vm_disks.clear();
    inventory::gather(&durable)
}

/// Brings the record up to date with every VM whose settings can be read.
/// With `look`, also which disks are behind their PCI devices now.
pub fn remember(storage: &StateFiles, look: bool) {
    // Again when someone else changed them meanwhile: this look may be old.
    while !remember_once(storage, look) {}
}

fn remember_once(storage: &StateFiles, look: bool) -> bool {
    let durable = storage.durable();
    let given: Vec<VmDisks> = Vms::system(storage.clone())
        .configs()
        .into_iter()
        .map(|(c, _)| VmDisks {
            vm: c.name,
            pool: c.pool,
            disks: c
                .disks
                .into_iter()
                .filter_map(|d| match d.source {
                    VmDiskSource::Physical { disk_id, .. } => Some(disk_id),
                    VmDiskSource::Volume { .. } => None,
                })
                .collect(),
            pci: c.pci.iter().map(at_address).collect(),
            ..VmDisks::default()
        })
        .collect();
    let present: Vec<(String, BTreeSet<String>)> =
        if look && given.iter().any(|v| !v.pci.is_empty()) {
            gather(&durable)
                .unwrap_or_default()
                .into_iter()
                // An id of this form can be another disk's after a restart.
                .filter(|d| !d.disk.id.starts_with("name-"))
                .map(|d| {
                    let controllers = enzimos_server_vms::host::disk_controllers(
                        std::path::Path::new("/"),
                        &d.disk.name,
                    );
                    (d.disk.id, controllers.unwrap_or_default())
                })
                .collect()
        } else {
            Vec::new()
        };
    let now = merge(&durable.vm_disks, &given, &present, removed);
    if now == durable.vm_disks {
        return true;
    }
    storage
        .update_durable(|s| {
            let current = s.vm_disks == durable.vm_disks;
            if current {
                s.vm_disks = now;
            }
            Ok(current)
        })
        .unwrap_or_else(|e| {
            tracing::error!(%e, "could not note the disks of the VMs");
            true
        })
}

/// Whether the VM's settings can't be read now, so nobody can take a disk
/// out of it.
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

/// [`remember`] on its own, so that a pool that doesn't answer holds up
/// nothing else.
pub fn remember_soon(storage: &StateFiles) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let storage = storage.clone();
    std::thread::spawn(move || {
        remember(&storage, false);
        RUNNING.store(false, Ordering::Release);
    });
}

/// Forgets the VMs of deleted pools.
pub fn forget(storage: &StateFiles, deleted: impl Fn(&str) -> bool) {
    if !storage.durable().vm_disks.iter().any(|v| deleted(&v.pool)) {
        return;
    }
    if let Err(e) = storage.update_durable(|s| {
        s.vm_disks.retain(|v| !deleted(&v.pool));
        Ok(())
    }) {
        tracing::error!(%e, "could not forget the disks of deleted VMs");
    }
}

/// Whether a VM is gone. One whose pool isn't open, or whose settings can't
/// be read, keeps its disks.
fn removed(v: &VmDisks) -> bool {
    let gone = std::fs::symlink_metadata(trust::root_dir(&v.pool).join(&v.vm))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    // On ZFS the folder is also missing while its dataset isn't mounted.
    let dataset = VmPaths::new(PoolKind::Zfs, &v.pool, &v.vm).dataset();
    // Asked last: the pool was open all the while.
    gone && try_run("zfs", &["list", "-H", "-o", "name", &dataset]).is_none()
        && trust::root_state(&v.pool) == trust::Root::Trusted
}

/// `vm-disk-free`: `{disk}`. Takes a disk from a VM whose settings can't be
/// read, because its pool is lost or its files are damaged: nobody can take
/// the disk out of such a VM. If the VM can be read again later, the disk is
/// its own again.
pub struct VmDiskFree(pub Vms);

impl VmDiskFree {
    /// The disk, with the VMs it is taken from.
    fn check(&self, id: &str) -> Result<(StorageDisk, Vec<VmDisks>), Refusal> {
        remember(&self.0.storage, true);
        let durable = self.0.storage.durable_checked()?;
        let disk = inventory::gather(&durable)?
            .into_iter()
            .find(|d| d.disk.id == id)
            .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
        let controllers = durable.controllers(&disk.disk.name);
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

impl Provider for VmDiskFree {
    fn name(&self) -> &'static str {
        "vm-disk-free"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (disk, vms) = self.check(param_str(params, "disk")?)?;
        let names: Vec<String> = vms
            .iter()
            .map(|v| format!("{} on the pool {}", v.vm, v.pool))
            .collect();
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
            let (disk, vms) = this.check(id)?;
            let controllers = this
                .0
                .storage
                .durable_checked()?
                .controllers(&disk.disk.name);
            this.0.storage.update_durable(|s| {
                take(&mut s.vm_disks, &vms, id, &controllers);
                Ok(())
            })?;
            Ok(json!({ "disk": id }))
        })
    }
}

/// Takes the disk `id` behind `controllers` from the VMs `from`.
fn take(all: &mut Vec<VmDisks>, from: &[VmDisks], id: &str, controllers: &BTreeSet<String>) {
    for v in all
        .iter_mut()
        .filter(|v| from.iter().any(|f| f.vm == v.vm && f.pool == v.pool))
    {
        v.disks.remove(id);
        v.behind.remove(id);
        v.pci.retain(|a| !controllers.contains(a));
    }
    all.retain(|v| !v.disks.is_empty() || !v.pci.is_empty() || !v.behind.is_empty());
}

/// A device's address while the chosen device is there. Marked otherwise, so
/// that the disk of whatever has the address now isn't taken for the VM's.
fn at_address(p: &VmPci) -> String {
    let now = enzimos_server_vms::host::pci_identity(std::path::Path::new("/"), &p.address);
    if p.path.is_empty() || passthrough::same(p, &now) {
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
        now.behind = present
            .iter()
            .filter(|(_, controllers)| !g.pci.is_disjoint(controllers))
            .map(|(id, _)| id.clone())
            .collect();
        // While the VM runs, the server doesn't see them, and a drive whose
        // address changed is still the VM's.
        let addresses = |v: &VmDisks| -> BTreeSet<String> {
            let plain = |a: &String| a.trim_start_matches(MOVED).to_owned();
            v.pci.iter().map(plain).collect()
        };
        if (now.behind.is_empty() || g.pci.iter().any(|a| a.starts_with(MOVED)))
            && !g.pci.is_empty()
            && let Some(o) = old
                .iter()
                .find(|o| same(o, g) && addresses(o) == addresses(g))
        {
            now.behind.extend(o.behind.iter().cloned());
        }
        out.push(now);
    }
    out.retain(|v| !v.disks.is_empty() || !v.pci.is_empty() || !v.behind.is_empty());
    out.sort_by(|a, b| (&a.vm, &a.pool).cmp(&(&b.vm, &b.pool)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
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
        let known = merge(&[], std::slice::from_ref(&given), &ssd, |_| false);
        assert_eq!(known[0].behind, set(&["ssd"]));
        // Running: the disk is out of sight. Then its pool is locked.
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

        // Another drive got the address: the VM's own stays its own.
        let other = [("server".to_owned(), set(&["0000:04:00.0"]))];
        let shifted = merge(
            &known,
            &[vm(&["hdd"], &["moved:0000:04:00.0"])],
            &other,
            |_| false,
        );
        assert_eq!(shifted[0].behind, set(&["ssd"]));

        // Another device, and in the end no VM.
        let moved = merge(&known, &[vm(&[], &["0000:05:00.0"])], &[], |_| false);
        assert!(moved[0].behind.is_empty() && moved[0].disks.is_empty());
        assert!(merge(&known, &[vm(&[], &[])], &[], |_| false).is_empty());
        assert!(merge(&known, &[], &[], |_| true).is_empty());

        // Freed by hand, disk by disk, while the VM can't be read.
        let from = lost.clone();
        take(&mut lost, &from, "ssd", &set(&["0000:04:00.0"]));
        assert!(lost[0].pci.is_empty() && lost[0].behind.is_empty());
        assert_eq!(lost[0].disks, set(&["hdd"]));
        take(&mut lost, &from, "hdd", &set(&[]));
        assert!(lost.is_empty());
    }
}
