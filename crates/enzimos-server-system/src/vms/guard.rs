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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    // libvirt's own words for a domain it does not know; "failed to get
    // domain" alone also precedes other errors.
    if stderr.contains("Domain not found: no domain with matching name") {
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
/// runs `work`, and thaws, retrying the thaw. `mark` records the guest as
/// possibly frozen before the freeze, so a recovery finds it even when this
/// process dies in between; `clear` drops that record once the guest is known
/// to be thawed. A guest left frozen is an error, and the record stays.
pub fn with_frozen<T>(
    mark: impl FnOnce() -> Result<(), Refusal>,
    freeze: impl FnOnce() -> Freeze,
    work: impl FnOnce() -> Result<T, Refusal>,
    mut thaw: impl FnMut() -> bool,
    pause: Duration,
    clear: impl FnOnce(),
) -> Result<(T, bool), Refusal> {
    mark()?;
    let outcome = freeze();
    let result = work();
    // A freeze whose answer was lost may have happened: thaw it too.
    if outcome != Freeze::NotFrozen {
        let mut thawed = false;
        for attempt in 0..5 {
            if thaw() {
                thawed = true;
                break;
            }
            std::thread::sleep(pause * (attempt + 1));
        }
        if !thawed {
            return Err(Refusal(
                "guest-frozen",
                "the guest's file systems stay frozen after the snapshot; the server keeps trying to thaw them, and restarting the VM thaws them for certain".into(),
            ));
        }
    }
    clear();
    result.map(|t| (t, outcome == Freeze::Frozen))
}

/// What asking a guest agent to freeze came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freeze {
    Frozen,
    /// The request never reached the guest: no agent, or no running VM.
    NotFrozen,
    /// No answer, a lost one, or an error after the request was sent.
    Unknown,
}

/// Classifies `virsh domfsfreeze`'s end: its exit code (124 and 137 when
/// the deadline stopped it) and error output.
pub fn freeze_outcome(code: Option<i32>, stderr: &str) -> Freeze {
    if code == Some(0) {
        return Freeze::Frozen;
    }
    let never_sent = [
        "agent is not connected",
        "agent is not configured",
        "domain is not running",
    ];
    if matches!(code, Some(c) if c != 124 && c != 137)
        && never_sent.iter().any(|m| stderr.contains(m))
    {
        return Freeze::NotFrozen;
    }
    Freeze::Unknown
}

/// Asks a guest's agent to freeze its file systems, within the deadline.
pub fn agent_freeze(name: &str) -> Freeze {
    let limit = AGENT_DEADLINE_SECONDS.to_string();
    let out = std::process::Command::new("timeout")
        .args([
            "--kill-after=5",
            &limit,
            "virsh",
            "-c",
            "qemu:///system",
            "-q",
            "domfsfreeze",
            name,
        ])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) => freeze_outcome(o.status.code(), &String::from_utf8_lossy(&o.stderr)),
        Err(_) => Freeze::NotFrozen,
    }
}

/// Before a new freeze: a guest still recorded as possibly frozen is thawed
/// first. When that fails the new snapshot is refused and the record stays
/// for the recovery to retry.
pub fn settle_pending_thaw(
    pending: bool,
    thaw: impl FnOnce() -> bool,
    clear: impl FnOnce(),
) -> Result<(), Refusal> {
    if !pending {
        return Ok(());
    }
    if thaw() {
        clear();
        return Ok(());
    }
    Err(Refusal(
        "guest-frozen",
        "an earlier snapshot may have left the guest's file systems frozen and they could not be thawed yet; the server keeps trying, and restarting the VM thaws them for certain".into(),
    ))
}

/// Whether a guest is recorded as possibly frozen.
pub fn maybe_frozen(name: &str) -> bool {
    Path::new(FROZEN_DIR).join(name).exists()
}

/// Where guests that may be frozen are recorded, one empty file per VM.
pub const FROZEN_DIR: &str = "/var/lib/enzimos-server-system/vms/frozen";

/// How long a call into a guest's agent may take.
pub const AGENT_DEADLINE_SECONDS: u32 = 60;

/// `virsh CMD NAME` through the guest agent, given up after a deadline: a
/// guest that stopped answering must not hold the VM's lock for ever.
pub fn agent_call(cmd: &str, name: &str) -> bool {
    bounded(
        AGENT_DEADLINE_SECONDS,
        "virsh",
        &["-c", "qemu:///system", "-q", cmd, name],
    )
}

/// Runs a program and reports success, killing it after `seconds`.
pub fn bounded(seconds: u32, program: &str, args: &[&str]) -> bool {
    let limit = seconds.to_string();
    let mut all = vec!["--kill-after=5", limit.as_str(), program];
    all.extend_from_slice(args);
    std::process::Command::new("timeout")
        .args(&all)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Records a guest as possibly frozen, durably.
pub fn mark_frozen(name: &str) -> Result<(), Refusal> {
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{FROZEN_DIR}: {e}"));
    std::fs::create_dir_all(FROZEN_DIR).map_err(fail)?;
    let f = std::fs::File::create(format!("{FROZEN_DIR}/{name}")).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    std::fs::File::open(FROZEN_DIR)
        .and_then(|d| d.sync_all())
        .map_err(fail)
}

pub fn clear_frozen(name: &str) {
    let _ = std::fs::remove_file(format!("{FROZEN_DIR}/{name}"));
}

/// Thaws guests recorded as possibly frozen. A VM whose lock is held is
/// being snapshotted now and is left to that work.
pub fn thaw_recorded(guards: &Guards) {
    let Ok(entries) = std::fs::read_dir(FROZEN_DIR) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !enzimos_server_vms::names::valid_vm_name(&name) {
            continue;
        }
        let lock = guards.vm(&name);
        let Ok(_held) = lock.try_lock() else {
            continue;
        };
        if agent_call("domfsthaw", &name) || confirmed_stopped(&name).unwrap_or(false) {
            clear_frozen(&name);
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
    let mut accounting = HUGEPAGES.lock().unwrap_or_else(|e| e.into_inner());
    // Starting until `start_finished`: no reconcile gives its pages back
    // meanwhile, whatever state it sees.
    accounting.insert(vm.to_owned());
    let m = enzimos_server_vms::host::memory(Path::new("/"));
    let page = m.hugepage_size.max(2 * enzimos_server_vms::MIB);
    let need = bytes.div_ceil(page);
    let mut owned = owned_pages();
    if m.hugepages_free >= need {
        netpolicy::record_hugepages(&mut owned, vm, 0);
        save_owned(&owned);
        return Ok(());
    }
    let grow = need - m.hugepages_free;
    let _ = std::fs::write(NR_HUGEPAGES, (m.hugepages_total + grow).to_string());
    let after = enzimos_server_vms::host::memory(Path::new("/"));
    let got = after.hugepages_total.saturating_sub(m.hugepages_total);
    if after.hugepages_free < need {
        let _ = std::fs::write(NR_HUGEPAGES, m.hugepages_total.to_string());
        accounting.remove(vm);
        return Err(Refusal(
            "hugepages-unavailable",
            format!(
                "only {got} of the {grow} more huge pages could be reserved, because memory is fragmented; turn huge pages off for this VM or restart the server and start it first"
            ),
        ));
    }
    netpolicy::record_hugepages(&mut owned, vm, got);
    save_owned(&owned);
    Ok(())
}

/// Serializes changes to the pool and its record, and holds the VMs whose
/// start is under way.
static HUGEPAGES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A start that reserved pages has finished, either way.
pub fn start_finished(vm: &str) {
    HUGEPAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(vm);
}

/// Gives back the pages reserved for VMs that no longer run. `running` is
/// sampled under the accounting lock, so it is never older than a
/// reservation; nothing is given back when it is unknown.
pub fn reconcile_hugepages(running: impl FnOnce() -> Option<Vec<String>>) {
    let starting = HUGEPAGES.lock().unwrap_or_else(|e| e.into_inner());
    let owned = owned_pages();
    if owned.is_empty() {
        return;
    }
    let Some(running) = running() else {
        return;
    };
    let keep = still_needed(&running, &starting);
    let (total, kept) = netpolicy::release_hugepages(total_pages(), &owned, &keep);
    if kept.len() != owned.len() {
        let _ = std::fs::write(NR_HUGEPAGES, total.to_string());
        save_owned(&kept);
    }
}

/// The VMs whose pages stay: those running and those starting.
fn still_needed(running: &[String], starting: &BTreeSet<String>) -> Vec<String> {
    running
        .iter()
        .cloned()
        .chain(starting.iter().cloned())
        .collect()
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
    );
    if let Some(why) = listing_in_use(name, listing.as_deref()) {
        return Some(why);
    }
    // Unknown counts as in use.
    let holders = |dev: &str| {
        std::fs::read_dir(format!("/sys/class/block/{dev}/holders"))
            .map(|d| d.count())
            .unwrap_or(1)
    };
    if holders(name) > 0 {
        return Some(format!(
            "{name} is held by another device, or cannot be checked"
        ));
    }
    let Ok(parts) = std::fs::read_dir(format!("/sys/block/{name}")) else {
        return Some(format!("{name} cannot be checked"));
    };
    for part in parts.flatten() {
        let p = part.file_name().to_string_lossy().into_owned();
        if p.starts_with(name) && holders(&p) > 0 {
            return Some(format!(
                "{p} is held by another device, or cannot be checked"
            ));
        }
    }
    None
}

/// What `lsblk --json` says about a disk being in use; a missing or
/// unreadable listing counts as in use.
fn listing_in_use(name: &str, listing: Option<&str>) -> Option<String> {
    let Some(json) = listing.and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok()) else {
        return Some(format!("{name} cannot be checked"));
    };
    mounted(&json["blockdevices"])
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
        assert!(stopped_from(
            false,
            "",
            "error: failed to get domain 'x'\nerror: Domain not found: no domain with matching name 'x'"
        )
        .unwrap());
        assert_eq!(
            stopped_from(
                false,
                "",
                "error: failed to get domain 'x'\nerror: Cannot recv data: Connection reset by peer"
            )
            .unwrap_err()
            .0,
            "vm-state-unknown"
        );
        assert_eq!(
            stopped_from(false, "", "error: failed to connect to the hypervisor")
                .unwrap_err()
                .0,
            "vm-state-unknown"
        );
    }

    #[test]
    fn a_frozen_guest_is_recorded_before_the_freeze_and_until_the_thaw() {
        use std::cell::RefCell;
        let log = RefCell::new(Vec::new());
        let step = |s: &'static str| log.borrow_mut().push(s);
        let r = with_frozen(
            || {
                step("mark");
                Ok(())
            },
            || {
                step("freeze");
                Freeze::Frozen
            },
            || {
                step("snapshot");
                Ok(1)
            },
            || {
                step("thaw");
                true
            },
            Duration::ZERO,
            || step("clear"),
        );
        assert_eq!(r.unwrap(), (1, true));
        // Interrupted anywhere after "freeze", the mark is already there.
        assert_eq!(
            *log.borrow(),
            ["mark", "freeze", "snapshot", "thaw", "clear"]
        );

        // A failed thaw is an error and keeps the mark, also after a failed
        // snapshot.
        for work in [Ok(()), Err(Refusal("vm-snapshot-failed", "x".into()))] {
            let cleared = Cell::new(false);
            let r = with_frozen(
                || Ok(()),
                || Freeze::Frozen,
                || work,
                || false,
                Duration::ZERO,
                || cleared.set(true),
            );
            assert_eq!(r.unwrap_err().0, "guest-frozen");
            assert!(!cleared.get());
        }
        // Without a durable mark, nothing is frozen.
        let r: Result<((), bool), Refusal> = with_frozen(
            || Err(Refusal("state-write-failed", "x".into())),
            || panic!("froze without a mark"),
            || Ok(()),
            || true,
            Duration::ZERO,
            || {},
        );
        assert_eq!(r.unwrap_err().0, "state-write-failed");
        // A retried thaw clears the mark; a guest that never froze too.
        let thaws = Cell::new(0);
        let cleared = Cell::new(false);
        let r = with_frozen(
            || Ok(()),
            || Freeze::Frozen,
            || Ok(()),
            || {
                thaws.set(thaws.get() + 1);
                thaws.get() == 3
            },
            Duration::ZERO,
            || cleared.set(true),
        );
        assert_eq!(r.unwrap(), ((), true));
        assert!(cleared.get());
        let cleared = Cell::new(false);
        let r = with_frozen(
            || Ok(()),
            || Freeze::NotFrozen,
            || Ok(()),
            || panic!("thawed"),
            Duration::ZERO,
            || cleared.set(true),
        );
        assert_eq!(r.unwrap(), ((), false));
        assert!(cleared.get());

        // The guest froze but its answer was lost: it is thawed anyway, and
        // stays recorded while the thaw fails.
        let thawed = Cell::new(false);
        let r = with_frozen(
            || Ok(()),
            || Freeze::Unknown,
            || Ok(()),
            || {
                thawed.set(true);
                true
            },
            Duration::ZERO,
            || {},
        );
        assert!(thawed.get());
        assert_eq!(
            r.unwrap(),
            ((), false),
            "a lost answer is not a consistent snapshot"
        );
        let cleared = Cell::new(false);
        let r = with_frozen(
            || Ok(()),
            || Freeze::Unknown,
            || Ok(()),
            || false,
            Duration::ZERO,
            || cleared.set(true),
        );
        assert_eq!(r.unwrap_err().0, "guest-frozen");
        assert!(!cleared.get());
    }

    #[test]
    fn a_second_snapshot_never_cancels_a_pending_thaw() {
        // The first request: the answer is lost and the thaw fails, so the
        // guest stays recorded.
        let marked = Cell::new(false);
        let r: Result<((), bool), Refusal> = with_frozen(
            || {
                marked.set(true);
                Ok(())
            },
            || Freeze::Unknown,
            || Ok(()),
            || false,
            Duration::ZERO,
            || marked.set(false),
        );
        assert!(r.is_err() && marked.get());
        // The second, while the agent still does not answer: refused, and the
        // record stays.
        let r = settle_pending_thaw(marked.get(), || false, || marked.set(false));
        assert_eq!(r.unwrap_err().0, "guest-frozen");
        assert!(marked.get());
        // Once a thaw succeeds, the record goes and snapshots go on.
        assert!(settle_pending_thaw(marked.get(), || true, || marked.set(false)).is_ok());
        assert!(!marked.get());
        assert!(settle_pending_thaw(false, || panic!("no thaw needed"), || {}).is_ok());
    }

    #[test]
    fn only_a_request_that_never_left_counts_as_not_frozen() {
        assert_eq!(freeze_outcome(Some(0), ""), Freeze::Frozen);
        assert_eq!(
            freeze_outcome(Some(1), "error: Guest agent is not responding: timed out"),
            Freeze::Unknown
        );
        assert_eq!(
            freeze_outcome(Some(124), ""),
            Freeze::Unknown,
            "the deadline stopped it"
        );
        assert_eq!(freeze_outcome(None, ""), Freeze::Unknown, "killed");
        assert_eq!(
            freeze_outcome(
                Some(1),
                "error: argument unsupported: QEMU guest agent is not connected"
            ),
            Freeze::NotFrozen
        );
        assert_eq!(
            freeze_outcome(
                Some(1),
                "error: Requested operation is not valid: domain is not running"
            ),
            Freeze::NotFrozen
        );
    }

    #[test]
    fn a_hung_call_is_given_up_after_its_deadline() {
        let start = std::time::Instant::now();
        assert!(!bounded(1, "sleep", &["30"]));
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(bounded(5, "true", &[]));
    }

    #[test]
    fn pages_of_a_vm_that_is_starting_stay() {
        let owned = BTreeMap::from([("win11".to_string(), 512u64), ("old".to_string(), 64u64)]);
        let starting = BTreeSet::from(["win11".to_string()]);
        // A state sample that says win11 is not running yet.
        let keep = still_needed(&[], &starting);
        let (total, kept) = netpolicy::release_hugepages(576, &owned, &keep);
        assert_eq!(total, 512, "only the stopped VM's pages go");
        assert!(kept.contains_key("win11") && !kept.contains_key("old"));
    }

    #[test]
    fn a_disk_that_cannot_be_checked_is_in_use() {
        assert!(listing_in_use("sdb", None).is_some());
        assert!(listing_in_use("sdb", Some("not json")).is_some());
        assert_eq!(
            listing_in_use(
                "sdb",
                Some(r#"{"blockdevices": [{"name": "sdb", "mountpoints": [null]}]}"#)
            ),
            None
        );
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
