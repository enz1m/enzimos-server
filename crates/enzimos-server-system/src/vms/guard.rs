//! What keeps concurrent work on VMs from colliding, and what checks the
//! state of the host before acting on it.
//!
//! Two workers change VMs: the operation queue and the job runner (backups
//! and restores), plus autostart. A VM name being created, restored, cloned
//! or imported is reserved for that work; a VM being changed, snapshotted or
//! started is locked. New VMs are built in a staging dataset that nobody
//! else can name and published by an exclusive rename, so a failure only
//! ever removes what this work created. Destructive steps need positive
//! proof that the VM is stopped, and a reviewed plan applies only to the VM
//! (UUID, dataset identity, configuration) it was made for.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use enzimos_server_protocol::PoolKind;
use enzimos_server_vms::layout::{self, VmPaths};
use enzimos_server_vms::netpolicy::{self, Forwarding};
use sha2::{Digest, Sha256};

use crate::operation::Refusal;
use crate::storage::{run, try_run};

/// Names reserved by work in progress, and one lock per VM.
#[derive(Default)]
pub struct Guards {
    names: Mutex<HashSet<String>>,
    vms: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

/// Holds a reserved name until dropped.
pub struct Reservation<'a> {
    guards: &'a Guards,
    name: String,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.guards.names.lock().expect("guards").remove(&self.name);
    }
}

impl Guards {
    /// Reserves a VM name for creating it; refused while other work holds it.
    pub fn reserve(&self, name: &str) -> Result<Reservation<'_>, Refusal> {
        let mut names = self.names.lock().expect("guards");
        if !names.insert(name.to_owned()) {
            return Err(Refusal(
                "name-taken",
                format!("{name} is being created by other work"),
            ));
        }
        Ok(Reservation {
            guards: self,
            name: name.to_owned(),
        })
    }

    pub fn reserved(&self, name: &str) -> bool {
        self.names.lock().expect("guards").contains(name)
    }

    /// The lock of one VM: held while it is changed, snapshotted, backed up
    /// or started.
    pub fn vm(&self, name: &str) -> Arc<Mutex<()>> {
        self.vms
            .lock()
            .expect("guards")
            .entry(name.to_owned())
            .or_default()
            .clone()
    }
}

/// Locks a VM's mutex, ignoring poisoning (a panicked worker released it).
pub fn hold(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

/// A staging name no VM can have (VM names are lowercase).
pub fn staging_name() -> String {
    let mut b = [0u8; 6];
    getrandom_fill(&mut b);
    format!(
        "Stage-{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    )
}

fn getrandom_fill(buf: &mut [u8]) {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(buf);
    }
}

/// Moves a finished staging dataset to its VM name. Refused, changing
/// nothing, when the name exists by now.
pub fn publish(kind: PoolKind, pool: &str, staging: &str, name: &str) -> Result<(), Refusal> {
    let from = VmPaths::new(kind, pool, staging);
    let to = VmPaths::new(kind, pool, name);
    match kind {
        PoolKind::Zfs => run(
            "name-taken",
            "zfs",
            &["rename", &from.dataset(), &to.dataset()],
        )
        .map(|_| ()),
        PoolKind::Btrfs | PoolKind::Array => {
            rename_noreplace(Path::new(&from.dir()), Path::new(&to.dir()))
        }
    }
}

/// `rename` that fails instead of replacing an existing target.
pub fn rename_noreplace(from: &Path, to: &Path) -> Result<(), Refusal> {
    nix::fcntl::renameat2(
        nix::fcntl::AT_FDCWD,
        from,
        nix::fcntl::AT_FDCWD,
        to,
        nix::fcntl::RenameFlags::RENAME_NOREPLACE,
    )
    .map_err(|e| Refusal("name-taken", format!("{}: {e}", to.display())))
}

/// Removes a staging dataset this work created, and nothing else.
pub fn discard(kind: PoolKind, pool: &str, staging: &str) {
    if !staging.starts_with("Stage-") {
        return;
    }
    for c in VmPaths::new(kind, pool, staging).destroy() {
        let _ = super::run_command("internal", &c);
    }
}

/// A VM's identity for plans: its dataset's own id (ZFS guid, btrfs
/// subvolume UUID) and the digest of its configuration. Recreating a VM
/// under the same name, or changing it, gives a different generation.
pub fn generation(paths: &VmPaths) -> Result<String, Refusal> {
    let id = match paths.kind {
        PoolKind::Zfs => run(
            "vm-state-unknown",
            "zfs",
            &["get", "-H", "-p", "-o", "value", "guid", &paths.dataset()],
        )?
        .trim()
        .to_owned(),
        PoolKind::Btrfs | PoolKind::Array => run(
            "vm-state-unknown",
            "btrfs",
            &["subvolume", "show", &paths.dir()],
        )?
        .lines()
        .find_map(|l| l.trim().strip_prefix("UUID:").map(|u| u.trim().to_owned()))
        .unwrap_or_default(),
    };
    if id.is_empty() {
        return Err(Refusal(
            "vm-state-unknown",
            format!("{} has no identity", paths.dataset()),
        ));
    }
    let bytes =
        std::fs::read(paths.config()).map_err(|e| Refusal("vm-state-unknown", e.to_string()))?;
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("{id}:{digest}"))
}

/// Whether libvirt says the VM is not running: `Ok(true)` for shut off or
/// not defined, `Ok(false)` for any other state, and an error when libvirt
/// cannot be asked. Destructive steps go ahead only on `Ok(true)`.
pub fn confirmed_stopped(name: &str) -> Result<bool, Refusal> {
    let out = std::process::Command::new("virsh")
        .args(["-c", "qemu:///system", "-q", "domstate", name])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| Refusal("vm-state-unknown", e.to_string()))?;
    stopped_from(
        out.status.success(),
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
    )
}

pub fn stopped_from(ok: bool, stdout: &str, stderr: &str) -> Result<bool, Refusal> {
    if ok {
        return Ok(stdout.trim() == "shut off");
    }
    if stderr.contains("failed to get domain") || stderr.contains("Domain not found") {
        return Ok(true);
    }
    Err(Refusal(
        "vm-state-unknown",
        format!("cannot tell whether the VM runs: {}", stderr.trim()),
    ))
}

/// Requires a VM to be positively stopped.
pub fn require_stopped(name: &str) -> Result<(), Refusal> {
    if confirmed_stopped(name)? {
        Ok(())
    } else {
        Err(Refusal("vm-running", format!("shut down {name} first")))
    }
}

/// Freezes the guest's file systems through its agent when it answers,
/// runs `work`, and thaws, retrying the thaw. A guest left frozen is an
/// error, recorded for another attempt later.
pub fn with_frozen<T>(
    freeze: impl FnOnce() -> bool,
    work: impl FnOnce() -> Result<T, Refusal>,
    mut thaw: impl FnMut() -> bool,
    pause: Duration,
    record_frozen: impl FnOnce(),
) -> Result<(T, bool), Refusal> {
    let frozen = freeze();
    let result = work();
    if frozen {
        let mut thawed = false;
        for attempt in 0..5 {
            if thaw() {
                thawed = true;
                break;
            }
            std::thread::sleep(pause * (attempt + 1));
        }
        if !thawed {
            record_frozen();
            return Err(Refusal(
                "guest-frozen",
                "the guest's file systems stay frozen after the snapshot; the server keeps trying to thaw them, and restarting the VM thaws them for certain".into(),
            ));
        }
    }
    result.map(|t| (t, frozen))
}

/// Where guests left frozen are recorded, one empty file per VM.
pub const FROZEN_DIR: &str = "/var/lib/enzimos-server-system/vms/frozen";

/// Tries again to thaw guests a snapshot left frozen.
pub fn thaw_recorded() {
    let Ok(entries) = std::fs::read_dir(FROZEN_DIR) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !enzimos_server_vms::names::valid_vm_name(&name) {
            continue;
        }
        let thawed = try_run("virsh", &["-c", "qemu:///system", "-q", "domfsthaw", &name])
            .is_some()
            || confirmed_stopped(&name).unwrap_or(false);
        if thawed {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

// ---------------------------------------------------------------- huge pages

const HUGEPAGES_FILE: &str = "/run/enzimos-server-system/vms/hugepages.json";
const NR_HUGEPAGES: &str = "/proc/sys/vm/nr_hugepages";

fn owned_pages() -> BTreeMap<String, u64> {
    std::fs::read(HUGEPAGES_FILE)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_owned(owned: &BTreeMap<String, u64>) {
    let _ = std::fs::create_dir_all(super::RUNTIME_DIR);
    let _ = std::fs::write(HUGEPAGES_FILE, serde_json::to_vec(owned).expect("json"));
}

fn total_pages() -> u64 {
    std::fs::read_to_string(NR_HUGEPAGES)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Grows the huge page pool by what a VM needs beyond the free pages and
/// records that growth as the VM's.
pub fn reserve_hugepages(vm: &str, bytes: u64) -> Result<(), Refusal> {
    let m = enzimos_server_vms::host::memory(Path::new("/"));
    let page = m.hugepage_size.max(2 * enzimos_server_vms::MIB);
    let need = bytes.div_ceil(page);
    let mut owned = owned_pages();
    owned.remove(vm);
    if m.hugepages_free >= need {
        save_owned(&owned);
        return Ok(());
    }
    let grow = need - m.hugepages_free;
    let _ = std::fs::write(NR_HUGEPAGES, (m.hugepages_total + grow).to_string());
    let after = enzimos_server_vms::host::memory(Path::new("/"));
    let got = after.hugepages_total.saturating_sub(m.hugepages_total);
    if after.hugepages_free < need {
        let _ = std::fs::write(NR_HUGEPAGES, m.hugepages_total.to_string());
        return Err(Refusal(
            "hugepages-unavailable",
            format!(
                "only {got} of the {grow} more huge pages could be reserved, because memory is fragmented; turn huge pages off for this VM or restart the server and start it first"
            ),
        ));
    }
    owned.insert(vm.to_owned(), got);
    save_owned(&owned);
    Ok(())
}

/// Gives back the pages reserved for VMs that no longer run.
pub fn reconcile_hugepages(running: &[String]) {
    let owned = owned_pages();
    if owned.is_empty() {
        return;
    }
    let (total, kept) = netpolicy::release_hugepages(total_pages(), &owned, running);
    if kept.len() != owned.len() {
        let _ = std::fs::write(NR_HUGEPAGES, total.to_string());
        save_owned(&kept);
    }
}

// ---------------------------------------------------------------- Docker

/// Replaces the server's exceptions in Docker's `DOCKER-USER` chain with
/// those `f` needs. Does nothing without Docker.
pub fn sync_forwarding(f: &Forwarding) {
    let Some(listing) = try_run("iptables", &["-w", "-S", "DOCKER-USER"]) else {
        return;
    };
    for spec in netpolicy::tagged_rules(&listing) {
        let mut args: Vec<&str> = vec!["-w", "-D", "DOCKER-USER"];
        args.extend(spec.iter().map(String::as_str));
        let _ = try_run("iptables", &args);
    }
    let listing = try_run("iptables", &["-w", "-S", "DOCKER-USER"]).unwrap_or_default();
    let first = netpolicy::insert_position(&listing);
    for (position, spec) in (first..).zip(netpolicy::docker_user_rules(f)) {
        let pos = position.to_string();
        let mut args: Vec<&str> = vec!["-w", "-I", "DOCKER-USER", &pos];
        args.extend(spec.iter().map(String::as_str));
        if let Err(e) = run("command-failed", "iptables", &args) {
            tracing::warn!(%e, "cannot let VM traffic through Docker's forwarding policy");
        }
    }
}

// ---------------------------------------------------------------- disks

/// Why the host uses a disk right now, if it does: something mounted on it
/// or a partition, swap, or a kernel holder (device mapper, md, LVM).
pub fn disk_in_use(name: &str) -> Option<String> {
    if !enzimos_server_vms::names::valid_iface(name) {
        return Some("unknown disk".into());
    }
    let listing = try_run(
        "lsblk",
        &[
            "--json",
            "--output",
            "NAME,MOUNTPOINTS",
            &format!("/dev/{name}"),
        ],
    )?;
    let json: serde_json::Value = serde_json::from_str(&listing).ok()?;
    if let Some(why) = mounted(&json["blockdevices"]) {
        return Some(why);
    }
    let holders = |dev: &str| {
        std::fs::read_dir(format!("/sys/class/block/{dev}/holders"))
            .map(|d| d.count())
            .unwrap_or(0)
    };
    if holders(name) > 0 {
        return Some(format!("{name} is held by another device"));
    }
    for part in std::fs::read_dir(format!("/sys/block/{name}"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let p = part.file_name().to_string_lossy().into_owned();
        if p.starts_with(name) && holders(&p) > 0 {
            return Some(format!("{p} is held by another device"));
        }
    }
    None
}

fn mounted(devices: &serde_json::Value) -> Option<String> {
    for d in devices.as_array().into_iter().flatten() {
        let points: Vec<&str> = d["mountpoints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str())
            .collect();
        if let Some(p) = points.first() {
            return Some(format!(
                "{} is in use at {p}",
                d["name"].as_str().unwrap_or("?")
            ));
        }
        if let Some(why) = mounted(&d["children"]) {
            return Some(why);
        }
    }
    None
}

/// The rollback journal of a VM: present while a multi-volume roll back
/// runs, so an interrupted one is noticed before the VM starts again.
pub fn rollback_journal(paths: &VmPaths) -> String {
    format!("{}/.snapshots/{}.rollback", paths.parent_dir(), paths.name)
}

/// The library file a VM's drive refers to.
pub fn library_file(name: &str) -> String {
    format!("{}/{name}", layout::LIBRARY_PATH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn reservations_block_concurrent_creation_until_released() {
        let g = Guards::default();
        let r = g.reserve("win11").unwrap();
        assert_eq!(g.reserve("win11").err().unwrap().0, "name-taken");
        assert!(g.reserved("win11"));
        drop(r);
        assert!(g.reserve("win11").is_ok());
        assert!(Arc::ptr_eq(&g.vm("a"), &g.vm("a")));
        assert!(staging_name().starts_with("Stage-"));
        assert!(!enzimos_server_vms::names::valid_vm_name(&staging_name()));
    }

    /// The publish step never replaces a VM that appeared meanwhile, and a
    /// discard only touches staging names.
    #[test]
    fn publish_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("Stage-1"), dir.path().join("win11"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        // A plain rename would replace a directory that is still empty.
        assert_eq!(rename_noreplace(&a, &b).unwrap_err().0, "name-taken");
        std::fs::write(b.join("vm.json"), b"theirs").unwrap();
        assert_eq!(rename_noreplace(&a, &b).unwrap_err().0, "name-taken");
        assert_eq!(std::fs::read(b.join("vm.json")).unwrap(), b"theirs");
        std::fs::remove_dir_all(&b).unwrap();
        rename_noreplace(&a, &b).unwrap();
        assert!(b.is_dir() && !a.exists());
        discard(PoolKind::Btrfs, "tank", "win11"); // not a staging name: nothing happens
    }

    #[test]
    fn only_a_positive_answer_counts_as_stopped() {
        assert!(stopped_from(true, "shut off\n", "").unwrap());
        assert!(!stopped_from(true, "running\n", "").unwrap());
        assert!(!stopped_from(true, "paused\n", "").unwrap());
        assert!(stopped_from(false, "", "error: failed to get domain 'x'").unwrap());
        assert_eq!(
            stopped_from(false, "", "error: failed to connect to the hypervisor")
                .unwrap_err()
                .0,
            "vm-state-unknown"
        );
    }

    #[test]
    fn a_failed_thaw_is_an_error_and_recorded() {
        let recorded = Cell::new(false);
        let r = with_frozen(
            || true,
            || Ok(1),
            || false,
            Duration::ZERO,
            || recorded.set(true),
        );
        assert_eq!(r.unwrap_err().0, "guest-frozen");
        assert!(recorded.get());
        // A failed snapshot still thaws, and a failed thaw still wins.
        let recorded = Cell::new(false);
        let r: Result<((), bool), Refusal> = with_frozen(
            || true,
            || Err(Refusal("vm-snapshot-failed", "x".into())),
            || false,
            Duration::ZERO,
            || recorded.set(true),
        );
        assert_eq!(r.unwrap_err().0, "guest-frozen");
        assert!(recorded.get());
        let thaws = Cell::new(0);
        let r = with_frozen(
            || true,
            || Ok(()),
            || {
                thaws.set(thaws.get() + 1);
                thaws.get() == 3
            },
            Duration::ZERO,
            || panic!("recorded"),
        );
        assert_eq!(r.unwrap(), ((), true));
        let r = with_frozen(
            || false,
            || Ok(()),
            || panic!("thawed"),
            Duration::ZERO,
            || panic!("recorded"),
        );
        assert_eq!(r.unwrap(), ((), false));
    }

    #[test]
    fn mountpoints_anywhere_mean_in_use() {
        let j = serde_json::json!([{"name": "sdb", "mountpoints": [null], "children": [{"name": "sdb1", "mountpoints": ["/mnt/x"]}]}]);
        assert!(mounted(&j).unwrap().contains("sdb1"));
        assert_eq!(
            mounted(&serde_json::json!([{"name": "sdb", "mountpoints": [null]}])),
            None
        );
    }
}
