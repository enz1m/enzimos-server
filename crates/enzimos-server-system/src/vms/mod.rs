//! Virtual machines: operations, queries, background jobs and the console.
//!
//! Each VM's configuration is `vm.json` in its dataset on a pool (see
//! `enzimos_server_vms::layout`); the list of VMs is whatever those files
//! say. libvirt's domain is written from it before every start.

pub mod bootctl;
pub mod console;
pub mod disks;
pub mod guard;
mod import;
pub mod jobs;
pub mod media;
pub mod on_pool;
pub mod ops;
pub mod queries;
pub mod trust;
pub mod usb_hotplug;

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use enzimos_server_protocol::{
    BootOptions, BootOptionsStatus, ComputerCheck, DiskRole, ForeignVms, PassthroughDisk,
    PciDevice, PoolKind, UsbDevice, VmConfig, VmHost, VmNetworkMode, VmState, VmUsb,
};
use enzimos_server_vms::host::{self, HostUses, PciNames};
use enzimos_server_vms::layout::{LIBRARY_PATH, VmPaths};
use enzimos_server_vms::validate::HostView;
use enzimos_server_vms::{Problem, bootopts, domain, igd};

use crate::operation::Refusal;
use crate::storage::state::StateFiles;
use crate::storage::{inventory, run, try_run};

/// Where the server keeps runtime files for VMs (domain XML being defined,
/// the autostart marker).
pub const RUNTIME_DIR: &str = "/run/enzimos-server-system/vms";

/// VMs the server did not start with itself, and why: one file each.
const HELD_DIR: &str = "/run/enzimos-server-system/vms/held";

pub fn hold_autostart(name: &str, why: &str) {
    let _ = std::fs::create_dir_all(HELD_DIR);
    let _ = std::fs::write(Path::new(HELD_DIR).join(name), why);
}

pub fn release_autostart(name: &str) {
    let _ = std::fs::remove_file(Path::new(HELD_DIR).join(name));
}

/// A VM's configuration as the server uses it: while a rollback of it is
/// unfinished, the host-side settings it had before (from the journal),
/// never what the snapshot brought back.
pub fn effective_config(
    paths: &VmPaths,
    read: impl FnOnce() -> Result<VmConfig, String>,
) -> Result<VmConfig, String> {
    match ops::pending_host_side(&guard::rollback_journal(paths), &paths.name) {
        Some(before) => Ok(before),
        None => read(),
    }
}

/// What the administrator should act on for a VM now, if anything.
pub fn attention(name: &str) -> Option<String> {
    if guard::maybe_frozen(name) {
        return Some("The guest's file systems may still be frozen after a snapshot: the server keeps asking its agent to thaw them. Restarting the VM thaws them for certain.".into());
    }
    std::fs::read_to_string(Path::new(HELD_DIR).join(name)).ok()
}
/// libvirt's system QEMU driver.
const CONNECT: &str = "qemu:///system";

/// Turns a planning problem into the service's refusal.
pub fn refusal(p: Problem) -> Refusal {
    Refusal(p.0, p.1)
}

/// Runs `virsh` against the system driver.
pub fn virsh(code: &'static str, args: &[&str]) -> Result<String, Refusal> {
    let mut all = vec!["-c", CONNECT, "-q"];
    all.extend_from_slice(args);
    run(code, "virsh", &all)
}

/// Runs a planned command (`[program, args...]`).
pub fn run_command(code: &'static str, command: &[String]) -> Result<String, Refusal> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| Refusal("plan-invalid", "empty command".into()))?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(code, program, &args)
}

fn write_private(path: &str, contents: &[u8]) -> Result<(), Refusal> {
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{path}: {e}"));
    let tmp = format!("{path}.new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    file.write_all(contents).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(fail)?;
    Ok(())
}

/// Reads and writes VM configurations, and knows the host.
#[derive(Clone)]
pub struct Vms {
    pub storage: StateFiles,
    root: PathBuf,
    pub(crate) jobs: Arc<jobs::Jobs>,
    pub(crate) stats: Arc<Mutex<queries::StatsState>>,
    /// Held while a configuration is read, changed and written.
    lock: Arc<Mutex<()>>,
    /// Reserved names and per-VM locks, shared by every worker.
    pub(crate) guards: Arc<guard::Guards>,
    /// Live USB hot-plug & auto-reconnect session tracker.
    pub(crate) usb_sessions: Arc<usb_hotplug::UsbHotplug>,
}

impl Vms {
    pub fn system(storage: StateFiles) -> Self {
        Self {
            storage,
            root: PathBuf::from("/"),
            jobs: Arc::default(),
            stats: Arc::default(),
            lock: Arc::default(),
            guards: Arc::default(),
            usb_sessions: Arc::default(),
        }
    }

    /// Managed pools that can hold VMs, the ISO library and VM backups, with
    /// their kinds.
    pub fn pools(&self) -> Vec<(String, PoolKind)> {
        self.storage
            .workloads()
            .pools
            .into_iter()
            .filter(|p| holds_vms(p.kind))
            .map(|p| (p.name, p.kind))
            .collect()
    }

    pub fn pool_kind(&self, pool: &str) -> Result<PoolKind, Refusal> {
        let kind = self
            .storage
            .workloads()
            .pools
            .into_iter()
            .find(|p| p.name == pool)
            .map(|p| p.kind)
            .ok_or_else(|| Refusal("pool-not-found", format!("there is no pool {pool}")))?;
        if !holds_vms(kind) {
            return Err(Refusal(
                "pool-unsuitable",
                format!(
                    "{pool} is an array of separate disks; VMs need a ZFS or btrfs pool for their volumes, snapshots and copies"
                ),
            ));
        }
        Ok(kind)
    }

    /// A pool's directory is mounted (it is on another device than its
    /// parent).
    pub fn pool_mounted(&self, pool: &str) -> bool {
        crate::storage::pool_mounted(pool)
    }

    /// The pools a VM needs: its own and those of its shared folders.
    pub(crate) fn pools_of(&self, config: &VmConfig) -> std::collections::BTreeSet<String> {
        let shares = self.storage.durable().shares;
        config
            .shared_folders
            .iter()
            .filter_map(|f| shares.iter().find(|s| s.name == f.share))
            .filter_map(|s| crate::resume::pool_of(&s.path).map(str::to_owned))
            .chain([config.pool.clone()])
            .collect()
    }

    pub fn paths(&self, pool: &str, name: &str) -> Result<VmPaths, Refusal> {
        Ok(VmPaths::new(self.pool_kind(pool)?, pool, name))
    }

    /// Every VM in a trusted root on a mounted pool, by name. Roots this
    /// server did not create are skipped (see [`Vms::foreign`]).
    pub fn configs(&self) -> Vec<(VmConfig, VmPaths)> {
        self.scan_configs(|_, why| tracing::warn!(why, "ignoring a VM"))
    }

    pub(crate) fn scan_configs(
        &self,
        mut failed: impl FnMut(Option<&str>, String),
    ) -> Vec<(VmConfig, VmPaths)> {
        let mut out = Vec::new();
        for (pool, kind) in self.pools() {
            if trust::root_state(&pool) != trust::Root::Trusted {
                continue;
            }
            let entries = match std::fs::read_dir(trust::root_dir(&pool)) {
                Ok(entries) => entries,
                Err(e) => {
                    failed(None, format!("{pool}: {e}"));
                    continue;
                }
            };
            let mut names: std::collections::BTreeSet<_> = entries
                .filter_map(|entry| entry.map_err(|e| failed(None, e.to_string())).ok())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect();
            if kind == PoolKind::Btrfs {
                // Older rollbacks moved the working subvolume before taking the snapshot.
                let missing: Vec<_> = names
                    .iter()
                    .filter_map(|n| n.strip_suffix(".rollback"))
                    .filter(|n| enzimos_server_vms::names::valid_vm_name(n) && !names.contains(*n))
                    .map(str::to_owned)
                    .collect();
                for name in missing {
                    let paths = VmPaths::new(kind, &pool, &name);
                    if ops::pending_host_side(&guard::rollback_journal(&paths), &name).is_none() {
                        continue;
                    }
                    use rustix::fs::{CWD, RenameFlags, renameat_with};
                    if let Err(e) = renameat_with(
                        CWD,
                        format!("{}.rollback", paths.dir()),
                        CWD,
                        paths.dir(),
                        RenameFlags::NOREPLACE,
                    ) {
                        tracing::warn!(%name, %e, "could not restore the working VM directory");
                    }
                    names.insert(name);
                }
            }
            for name in names {
                if !enzimos_server_vms::names::valid_vm_name(&name) {
                    continue;
                }
                let paths = VmPaths::new(kind, &pool, &name);
                match effective_config(&paths, || trust::read_config(&paths)) {
                    Ok(config) => out.push((config, paths)),
                    Err(why)
                        if std::fs::symlink_metadata(paths.config())
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        tracing::warn!(%pool, %name, why, "ignoring a folder without a VM configuration")
                    }
                    Err(why) => failed(Some(&name), format!("VM {name} on pool {pool}: {why}")),
                }
            }
        }
        out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        out
    }

    /// Pools with VM state this server did not create, and what is there.
    pub fn foreign(&self) -> Vec<ForeignVms> {
        self.pools()
            .into_iter()
            .filter_map(|(pool, _)| match trust::root_state(&pool) {
                trust::Root::Foreign(reason) => {
                    let mut vms: Vec<String> = std::fs::read_dir(trust::root_dir(&pool))
                        .map(|rd| {
                            rd.flatten()
                                .filter_map(|e| e.file_name().into_string().ok())
                                .filter(|n| enzimos_server_vms::names::valid_vm_name(n))
                                .collect()
                        })
                        .unwrap_or_default();
                    vms.sort();
                    Some(ForeignVms { pool, vms, reason })
                }
                _ => None,
            })
            .collect()
    }

    /// Makes the pool's VM root trusted, creating it when missing.
    pub fn ensure_root(&self, pool: &str) -> Result<(), Refusal> {
        let kind = self.pool_kind(pool)?;
        self.storage.require_open(pool)?;
        let paths = VmPaths::new(kind, pool, "x");
        trust::ensure_root(pool, || match kind {
            PoolKind::Zfs => run(
                "vm-create-failed",
                "zfs",
                &["create", &paths.parent_dataset()],
            )
            .map(|_| ()),
            PoolKind::Btrfs | PoolKind::Array => run(
                "vm-create-failed",
                "btrfs",
                &["subvolume", "create", &paths.parent_dir()],
            )
            .map(|_| ()),
        })
    }

    pub fn find(&self, name: &str) -> Result<(VmConfig, VmPaths), Refusal> {
        self.configs()
            .into_iter()
            .find(|(c, _)| c.name == name)
            .ok_or_else(|| Refusal("vm-not-found", format!("there is no VM {name}")))
    }

    /// Writes `vm.json` atomically.
    pub fn write_config(&self, paths: &VmPaths, config: &VmConfig) -> Result<(), Refusal> {
        let _guard = self.lock.lock().expect("vm lock");
        let bytes = serde_json::to_vec_pretty(config).expect("configs serialize");
        disks::publish(&self.storage, config, || {
            write_private(&paths.config(), &bytes)?;
            // The old assignment may be released only after the rename is durable.
            std::fs::File::open(paths.dir())
                .and_then(|dir| dir.sync_all())
                .map_err(|e| Refusal("state-write-failed", e.to_string()))
        })
    }

    /// Library images by name, including ones still arriving.
    pub fn library(&self) -> (Vec<String>, Vec<String>) {
        use std::os::fd::AsRawFd;
        let base = crate::safe_fs::open_dir(Path::new(LIBRARY_PATH));
        let list = |dir: &str, ext: &str| -> Vec<String> {
            let folder = base
                .as_ref()
                .ok()
                .and_then(|b| crate::safe_fs::open_dir_beneath(b, Path::new(dir)).ok());
            let mut out: Vec<String> = folder
                .and_then(|f| std::fs::read_dir(format!("/proc/self/fd/{}", f.as_raw_fd())).ok())
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| e.file_name().into_string().ok())
                        .filter(|n| n.to_ascii_lowercase().ends_with(ext) && !n.starts_with('.'))
                        .collect()
                })
                .unwrap_or_default();
            out.sort();
            out
        };
        let mut isos = list("", ".iso");
        for pending in list(".transfers", ".iso.partial") {
            let name = pending.trim_end_matches(".partial").to_owned();
            if !isos.contains(&name) {
                isos.push(name);
            }
        }
        (isos, list("vbios", ".rom"))
    }

    fn shares(&self) -> Vec<enzimos_server_protocol::Share> {
        crate::storage::shares::list(&self.storage)
    }

    /// Disks the host does not use, which VMs may take over: empty disks
    /// and plain file systems that nothing has mounted or holds. System,
    /// pool, imported, importable and unrecognised disks never qualify.
    pub fn passthrough_disks(&self) -> Vec<PassthroughDisk> {
        let (Ok(durable), Ok(runtime)) = (
            self.storage.durable_checked(),
            self.storage.runtime_checked(),
        ) else {
            return Vec::new();
        };
        if durable.require_vm_scan().is_err() {
            return Vec::new();
        }
        let inventory = disks::gather(&durable).unwrap_or_default();
        inventory
            .into_iter()
            .filter(|d| {
                !d.by_id.is_empty() && !d.identity_shared && !d.disk.id.starts_with("name-")
            })
            .filter_map(|d| {
                let contents = match &d.role {
                    DiskRole::Empty => String::new(),
                    DiskRole::PlainData { filesystem, label } => {
                        if label.is_empty() {
                            filesystem.clone()
                        } else {
                            format!("{filesystem} \u{201c}{label}\u{201d}")
                        }
                    }
                    _ => return None,
                };
                if guard::disk_in_use(&d.disk.name).is_some() {
                    return None;
                }
                let imported = runtime.imports.iter().any(|i| i.id.contains(&d.disk.id));
                if imported {
                    return None;
                }
                let used_by = durable
                    .vms_of(&d.disk.id, &durable.controllers(&d.disk.name).ok()?)
                    .map(|v| v.vm.clone())
                    .collect();
                Some(PassthroughDisk {
                    disk_id: d.disk.id.clone(),
                    by_id: d.by_id.clone(),
                    model: d.disk.model.clone(),
                    serial: d.disk.serial.clone(),
                    size_bytes: d.disk.size_bytes,
                    contents,
                    used_by,
                })
            })
            .collect()
    }

    /// What the host itself needs. An incomplete picture is an error: a
    /// device must never be given away because a probe failed.
    fn host_uses(
        &self,
        mut usb: Option<&mut BTreeMap<String, Vec<String>>>,
        mut pci: Option<&mut BTreeMap<String, Vec<String>>>,
    ) -> Result<HostUses, Refusal> {
        let unknown = |e: String| {
            Refusal(
                "host-unknown",
                format!("cannot tell which devices the server needs: {e}"),
            )
        };
        let durable = self.storage.durable_checked()?;
        let inventory = disks::gather(&durable).map_err(|r| unknown(r.1))?;
        let mut uses = HostUses {
            uplinks: protected_interfaces().map_err(unknown)?,
            ..HostUses::default()
        };
        let smart = inventory::smart_pool_disks().map_err(|r| unknown(r.1))?;
        if let Some(map) = pci.as_mut() {
            for v in &durable.vm_disks {
                for address in &v.pci {
                    map.entry(address.clone()).or_default().push(v.vm.clone());
                }
            }
        }
        for d in inventory {
            let controllers = durable.controllers(&d.disk.name)?;
            let owners: Vec<_> = durable
                .vms_of(&d.disk.id, &controllers)
                .map(|v| v.vm.clone())
                .collect();
            if let Err(e) = durable.require_vm_scan() {
                uses.used_disks.push((d.disk.name, e.1));
                continue;
            }
            if let Some(map) = pci.as_mut()
                && !owners.is_empty()
            {
                for address in host::disk_controllers(&self.root, &d.disk.name).map_err(unknown)? {
                    map.entry(address)
                        .or_default()
                        .extend(owners.iter().cloned());
                }
            }
            if let Some(map) = usb.as_mut() {
                if !(matches!(d.role, DiskRole::Empty | DiskRole::PlainData { .. })
                    || disks::known_encrypted_usb(&durable, &d.disk.id, &controllers, &d.role))
                    || d.disk.id.starts_with("name-")
                {
                    uses.used_disks
                        .push((d.disk.name, "not available for USB passthrough".into()));
                    continue;
                }
                map.insert(d.disk.name.clone(), owners);
            }
            if d.identity_shared || d.role == DiskRole::System {
                uses.system_disks.push(d.disk.name);
            } else if let Some(why) =
                storage_use(&d.role, smart.get(&d.disk.id).map(String::as_str), || {
                    // A disk given by itself can't also go with its controller.
                    durable
                        .vm_disks
                        .iter()
                        .find(|v| {
                            v.disks.contains(&d.disk.id)
                                || (usb.is_none()
                                    && v.usb.iter().any(|(key, ids)| {
                                        ids.contains(&d.disk.id) || controllers.contains(key)
                                    }))
                        })
                        .map(|v| format!("given to the VM {}", v.vm))
                        .or_else(|| guard::disk_in_use(&d.disk.name))
                })
            {
                let what = [d.disk.name.as_str(), &d.disk.model, &d.disk.serial]
                    .into_iter()
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                uses.used_disks
                    .push((d.disk.name, format!("{what}: {why}")));
            }
        }
        Ok(uses)
    }

    /// PCI devices with the VMs configured to use them, and what the host
    /// needs them for; an error when that cannot be told.
    pub fn pci_devices(&self, configs: &[(VmConfig, VmPaths)]) -> Result<Vec<PciDevice>, Refusal> {
        let mut owners = BTreeMap::new();
        let mut devices = host::pci_devices(
            &self.root,
            &self.host_uses(None, Some(&mut owners))?,
            &PciNames::load(&self.root),
        )
        .map_err(|e| {
            Refusal(
                "host-unknown",
                format!("cannot tell which devices the server needs: {e}"),
            )
        })?;
        let sriov_rules = std::fs::read_to_string(
            self.root
                .join(bootopts::SRIOV_UDEV_RULES.trim_start_matches('/')),
        )
        .unwrap_or_default();
        let configured_sriov = bootopts::parse_sriov_udev_rules(&sriov_rules);
        host::attach_gpu_sharing(&self.root, &mut devices, &configured_sriov);
        for d in &mut devices {
            d.used_by = configs
                .iter()
                .filter(|(c, _)| c.pci.iter().any(|p| p.address == d.address))
                .map(|(c, _)| c.name.clone())
                .chain(owners.remove(&d.address).unwrap_or_default())
                .collect();
            d.used_by.sort();
            d.used_by.dedup();
        }
        Ok(devices)
    }

    /// Checks the USB devices a VM is given against what is plugged in: a
    /// match must be unambiguous, must not be a drive or NIC the server uses,
    /// and must not be live-attached to another running VM.
    pub fn usb_problem(&self, vm: &str, usb: &[VmUsb]) -> Result<(), Refusal> {
        // An unrelated inventory lock during boot must not block a VM
        // that requests no USB devices.
        if usb.is_empty() {
            return Ok(());
        }
        let plugged = self.usb_devices(&self.configs());
        if let Err(i) = enzimos_server_vms::usb::assign(usb, &plugged) {
            let want = &usb[i];
            return Err(Refusal(
                "usb-ambiguous",
                format!(
                    "more devices match {} ({}:{}) than this VM is given; select a specific port or unplug the others first",
                    want.name, want.vendor_id, want.product_id
                ),
            ));
        }
        for want in usb {
            let matcher = enzimos_server_vms::usb::UsbMatcher::from_config(want);
            let matches: Vec<&UsbDevice> = plugged.iter().filter(|d| matcher.matches(d)).collect();
            for d in matches {
                if let Some(why) = &d.host_use {
                    return Err(Refusal(
                        "passthrough-refused",
                        format!("{} cannot be given to a VM: {why}", want.name),
                    ));
                }
                if let Some(owner) = d.used_by.iter().find(|owner| *owner != vm) {
                    return Err(Refusal(
                        "device-busy",
                        format!("{} is assigned to {owner}", want.name),
                    ));
                }
                if let Some(owner) = self.usb_sessions.owner_of(d)
                    && owner != vm
                {
                    return Err(Refusal(
                        "device-busy",
                        format!("{} is currently attached to running VM {owner}", want.name),
                    ));
                }
            }
        }
        Ok(())
    }

    fn usb_host_use(
        &self,
        d: &mut UsbDevice,
        uses: &HostUses,
        owners: &BTreeMap<String, Vec<String>>,
    ) -> Option<String> {
        let carried: Vec<String> = uses
            .uplinks
            .iter()
            .flat_map(|u| host::lower_devices(&self.root, u))
            .collect();
        if let Some(iface) = host::usb_interfaces(&self.root, &d.port)
            .into_iter()
            .find(|i| carried.contains(i))
        {
            return Some(format!("it carries the server's network ({iface})"));
        }
        let disks = match host::usb_disks(&self.root, &d.port) {
            Ok(disks) => disks,
            Err(e) => return Some(format!("cannot check USB disks: {e}")),
        };
        for disk in disks {
            let Some(vms) = owners.get(&disk) else {
                return Some(format!("{disk} is not available for USB passthrough"));
            };
            d.used_by.extend(vms.iter().cloned());
            let host_disk = uses.system_disks.contains(&disk)
                || uses.used_disks.iter().any(|(name, _)| *name == disk);
            if let Some(why) = host_disk
                .then(|| format!("{disk} is used by the server"))
                .or_else(|| guard::disk_in_use(&disk))
            {
                return Some(why);
            }
        }
        None
    }

    pub fn usb_devices(&self, configs: &[(VmConfig, VmPaths)]) -> Vec<UsbDevice> {
        let mut devices = host::usb_devices(&self.root);
        let mut owners = BTreeMap::new();
        let uses = self.host_uses(Some(&mut owners), None);
        for d in &mut devices {
            d.used_by = configs
                .iter()
                .filter(|(c, _)| {
                    c.usb
                        .iter()
                        .any(|u| enzimos_server_vms::usb::UsbMatcher::from_config(u).matches(d))
                })
                .map(|(c, _)| c.name.clone())
                .collect();
            d.host_use = match &uses {
                Ok(uses) => self.usb_host_use(d, uses, &owners),
                Err(e) => Some(e.1.clone()),
            };
            d.used_by.sort();
            d.used_by.dedup();
            d.live_vm = self.usb_sessions.owner_of(d);
        }
        devices
    }

    /// What validation needs, for every VM but `exclude`.
    pub fn host_view(&self, exclude: &str) -> HostView {
        let configs = self.configs();
        let (library, _) = self.library();
        HostView {
            cpus: host::cpus(&self.root),
            memory: host::memory(&self.root),
            interfaces: host::interfaces(&self.root),
            pools: self.pools(),
            shares: self
                .shares()
                .into_iter()
                .map(|s| (s.name, s.read_only))
                .collect(),
            library,
            disks: self.passthrough_disks(),
            others: configs
                .into_iter()
                .map(|(c, _)| c)
                .filter(|c| c.name != exclude)
                .collect(),
        }
    }

    /// The boot options configured for the next start and those in effect.
    pub fn boot_status(&self, devices: &[PciDevice]) -> BootOptionsStatus {
        let read = |p: &str| {
            std::fs::read_to_string(self.root.join(p.trim_start_matches('/'))).unwrap_or_default()
        };
        let mut configured = bootopts::parse_cmdline(&read(bootopts::CMDLINE));
        configured.vfio = bootopts::parse_udev_rules(&read(bootopts::UDEV_RULES), devices);
        configured.sriov_vfs = bootopts::parse_sriov_udev_rules(&read(bootopts::SRIOV_UDEV_RULES));
        let mut active = bootopts::parse_cmdline(&read("/proc/cmdline"));
        active.vfio = bound_at_boot(devices, &self.states(), igd::held(&self.root));
        active.sriov_vfs = devices
            .iter()
            .filter_map(|d| {
                let s = d.sharing.as_ref()?;
                (s.active_vfs > 0).then(|| enzimos_server_protocol::SriovVfConfig {
                    address: d.address.clone(),
                    num_vfs: s.active_vfs,
                    driver: d.driver.clone(),
                })
            })
            .collect();
        let release = read("/proc/sys/kernel/osrelease");
        let same = |a: &BootOptions, b: &BootOptions| {
            let mut x = a.vfio.clone();
            let mut y = b.vfio.clone();
            x.sort();
            y.sort();
            let mut sx: Vec<_> = a
                .sriov_vfs
                .iter()
                .map(|s| (&s.address, s.num_vfs))
                .collect();
            let mut sy: Vec<_> = b
                .sriov_vfs
                .iter()
                .map(|s| (&s.address, s.num_vfs))
                .collect();
            sx.sort();
            sy.sort();
            x == y
                && sx == sy
                && a.gvtg == b.gvtg
                && a.isolated_cpus == b.isolated_cpus
                && a.acs_override == b.acs_override
                && a.iommu == b.iommu
        };
        BootOptionsStatus {
            restart_needed: !same(&configured, &active),
            acs_override_supported: bootopts::acs_override_supported(release.trim()),
            locked: bootctl::locked(),
            reverted: bootctl::reverted(),
            configured,
            active,
        }
    }

    /// Everything the host offers VMs.
    pub fn host(&self) -> VmHost {
        let kvm = host::kvm(&self.root);
        let groups = host::iommu_groups(&self.root, &kvm.vendor);
        let configs = self.configs();
        let memory = host::memory(&self.root);
        // For display, an incomplete picture still lists the devices; every
        // action on them checks again and refuses.
        let pci = self.pci_devices(&configs).unwrap_or_else(|_| {
            host::pci_devices(
                &self.root,
                &HostUses::default(),
                &PciNames::load(&self.root),
            )
            .unwrap_or_default()
        });
        let boot = self.boot_status(&pci);
        let graphics = enzimos_server_vms::gpu::host_graphics(&self.root, &pci);
        VmHost {
            kvm: kvm.available,
            kvm_problem: kvm.problem,
            cpu_vendor: kvm.vendor,
            cpu_model: kvm.model,
            iommu: groups.is_ok(),
            iommu_problem: groups.as_ref().err().cloned(),
            iommu_groups: groups.unwrap_or_default(),
            cpus: host::cpus(&self.root),
            memory_total_bytes: memory.total,
            memory_available_bytes: memory.available,
            hugepage_bytes: memory.hugepage_size,
            hugepages_free: memory.hugepages_free,
            interfaces: host::interfaces(&self.root),
            usb: self.usb_devices(&configs),
            disks: self.passthrough_disks(),
            graphics,
            pools: self.pools().into_iter().map(|(n, _)| n).collect(),
            shares: self.shares().into_iter().map(|s| s.name).collect(),
            pci,
            boot,
        }
    }

    /// Whether a VM could have this computer's graphics and SSDs.
    pub fn computer_check(&self) -> ComputerCheck {
        let known = self.pci_devices(&self.configs());
        let uses_known = known.is_ok();
        let devices = known.unwrap_or_else(|_| {
            host::pci_devices(
                &self.root,
                &HostUses::default(),
                &PciNames::load(&self.root),
            )
            .unwrap_or_default()
        });
        enzimos_server_vms::computer::check(&self.root, &devices, uses_known)
    }

    /// Whether KVM can run VMs, or a refusal saying why not.
    pub fn require_kvm(&self) -> Result<(), Refusal> {
        let kvm = host::kvm(&self.root);
        match kvm.problem {
            None => Ok(()),
            Some(why) => Err(Refusal("no-kvm", why)),
        }
    }

    /// Writes the libvirt domain for `config`.
    pub fn define(&self, config: &VmConfig, paths: &VmPaths) -> Result<(), Refusal> {
        let shares = self.shares();
        let mut config = config.clone();
        // A share may have become read-only since it was added to the VM.
        for folder in &mut config.shared_folders {
            folder.read_only |= shares.iter().any(|s| s.name == folder.share && s.read_only);
        }
        let config = &config;
        let shares: Vec<_> = shares.into_iter().map(|s| (s.name, s.path)).collect();
        let needs_egl = config.graphics.accel3d || config.mdev.iter().any(|m| m.display);
        let auto_render_node = if needs_egl && config.graphics.render_node.is_empty() {
            let pci = host::pci_devices(
                &self.root,
                &HostUses::default(),
                &PciNames::load(&self.root),
            )
            .unwrap_or_default();
            enzimos_server_vms::gpu::host_graphics(&self.root, &pci).default_render_node
        } else {
            None
        };
        let plugged = host::usb_devices(&self.root);
        // By bus and device where the ids alone name several devices.
        let several = |u: &VmUsb| {
            let ids = |v: &str, p: &str| v == u.vendor_id && p == u.product_id;
            config
                .usb
                .iter()
                .filter(|o| ids(&o.vendor_id, &o.product_id))
                .count()
                .max(
                    plugged
                        .iter()
                        .filter(|d| ids(&d.vendor_id, &d.product_id))
                        .count(),
                )
                > 1
        };
        let usb_resolved: Vec<Option<(u32, u32)>> =
            enzimos_server_vms::usb::assign(&config.usb, &plugged)
                .unwrap_or_default()
                .into_iter()
                .zip(&config.usb)
                .map(|(d, u)| {
                    d.filter(|d| d.bus > 0 && d.device > 0)
                        .filter(|_| !u.serial.is_empty() || !u.port.is_empty() || several(u))
                        .map(|d| (d.bus, d.device))
                })
                .collect();
        let pci_drives = host::pci_drives(&self.root);
        let igd_gms = config
            .pci
            .iter()
            .find(|d| igd::is_igd(&d.vendor_id, &d.address))
            .and_then(|d| igd::gms(&d.device_id));
        let xml = domain::render(
            config,
            &domain::Inputs {
                paths,
                library: LIBRARY_PATH,
                share_paths: &shares,
                render_node: auto_render_node.as_deref(),
                usb_resolved: &usb_resolved,
                pci_drives: &pci_drives,
                igd_gms,
            },
        );
        std::fs::create_dir_all(RUNTIME_DIR)
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
        let file = format!("{RUNTIME_DIR}/{}.xml", config.name);
        write_private(&file, xml.as_bytes())?;
        let out = virsh("vm-define-failed", &["define", &file]);
        let _ = std::fs::remove_file(&file);
        out.map(|_| ())
    }

    /// Every libvirt domain's state, by name; empty when libvirt cannot be
    /// asked.
    pub fn states(&self) -> BTreeMap<String, VmState> {
        self.try_states().unwrap_or_default()
    }

    /// Every libvirt domain's state, or nothing when libvirt cannot be asked.
    pub fn try_states(&self) -> Option<BTreeMap<String, VmState>> {
        let out = try_run(
            "virsh",
            &["-c", CONNECT, "-q", "domstats", "--raw", "--state"],
        )?;
        Some(
            enzimos_server_vms::stats::parse(&out)
                .into_iter()
                .map(|(name, r)| (name, state_of(r.state)))
                .collect(),
        )
    }

    pub fn state(&self, name: &str) -> VmState {
        self.states()
            .get(name)
            .copied()
            .unwrap_or(VmState::Unavailable)
    }

    /// Addresses of a running VM, from the NAT network's leases or the
    /// guest agent.
    pub fn addresses(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for source in ["lease", "agent"] {
            let Some(text) = try_run(
                "virsh",
                &["-c", CONNECT, "-q", "domifaddr", name, "--source", source],
            ) else {
                continue;
            };
            for line in text.lines() {
                // vnet0  52:54:00:..  ipv4  192.168.122.105/24
                let fields: Vec<&str> = line.split_whitespace().collect();
                if let Some(addr) = fields.last()
                    && let Some((ip, _)) = addr.split_once('/')
                    // A guest's agent can answer anything.
                    && ip.parse::<std::net::IpAddr>().is_ok()
                    && !ip.starts_with("127.")
                    && ip != "::1"
                    && !ip.starts_with("fe80")
                    && !out.iter().any(|o| o == ip)
                {
                    out.push(ip.to_owned());
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    /// The NAT network exists and runs.
    pub fn ensure_nat(&self) -> Result<(), Refusal> {
        let defined = try_run(
            "virsh",
            &["-c", CONNECT, "-q", "net-info", domain::NAT_NETWORK],
        );
        if defined.is_none() {
            let routes: Vec<String> = std::fs::read_to_string(self.root.join("proc/net/route"))
                .unwrap_or_default()
                .lines()
                .skip(1)
                .filter_map(|l| l.split_whitespace().nth(1).map(String::from))
                .collect();
            let xml = domain::nat_network(domain::nat_subnet(&routes));
            std::fs::create_dir_all(RUNTIME_DIR)
                .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
            let file = format!("{RUNTIME_DIR}/network.xml");
            write_private(&file, xml.as_bytes())?;
            let defined = virsh("vm-network-failed", &["net-define", &file]);
            let _ = std::fs::remove_file(&file);
            defined?;
            virsh("vm-network-failed", &["net-autostart", domain::NAT_NETWORK])?;
        }
        let active = try_run(
            "virsh",
            &["-c", CONNECT, "-q", "net-info", domain::NAT_NETWORK],
        )
        .is_some_and(|t| {
            t.lines()
                .any(|l| l.starts_with("Active:") && l.contains("yes"))
        });
        if !active {
            virsh("vm-network-failed", &["net-start", domain::NAT_NETWORK])?;
        }
        Ok(())
    }
}

/// libvirt's state numbers.
pub fn state_of(n: u32) -> VmState {
    match n {
        1 | 2 => VmState::Running,
        3 | 7 => VmState::Paused,
        4 => VmState::ShuttingDown,
        5 | 0 => VmState::Stopped,
        6 => VmState::Crashed,
        _ => VmState::Unavailable,
    }
}

/// Interfaces the server is reached through: those holding a global
/// address, and the one with the default route. Virtual interfaces of VMs
/// and containers are not uplinks.
pub fn uplinks() -> Result<Vec<String>, String> {
    let out = run("host-unknown", "ip", &["-j", "address", "show"]).map_err(|r| r.1)?;
    let json: serde_json::Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    let mut list = uplinks_from(&json);
    if let Some(def) = host::default_route(Path::new("/"))
        && !list.contains(&def)
    {
        list.push(def);
    }
    Ok(list)
}

/// Interfaces with an address beyond this machine, from `ip -j address`.
fn addressed(json: &serde_json::Value) -> Vec<String> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter(|i| {
            i["addr_info"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x["scope"] == "global"))
        })
        .filter_map(|i| i["ifname"].as_str().map(String::from))
        .filter(|n| n != "lo")
        .collect()
}

/// Where VM traffic leaves the server through NAT: addressed interfaces,
/// without the bridges and taps of VMs and Docker.
pub fn uplinks_from(json: &serde_json::Value) -> Vec<String> {
    let virtual_prefixes = ["virbr", "veth", "vnet", "macvtap", "tap"];
    addressed(json)
        .into_iter()
        .filter(|n| !virtual_prefixes.iter().any(|p| n.starts_with(p)) && !host::docker_bridge(n))
        .collect()
}

/// Every interface the server may be reached through: each one with an
/// address and the one with the default route. Their physical devices
/// (below bridges, bonds and VLANs) stay with the server, whatever their
/// names.
pub fn protected_interfaces() -> Result<Vec<String>, String> {
    let out = run("host-unknown", "ip", &["-j", "address", "show"]).map_err(|r| r.1)?;
    let json: serde_json::Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    let mut list = protected_from(&json, host::default_route(Path::new("/")));
    // Also those still waiting for an address (a lease in progress).
    for iface in nm_interfaces()? {
        if !list.contains(&iface) {
            list.push(iface);
        }
    }
    Ok(list)
}

/// Interfaces NetworkManager is bringing up or has up; an error when it
/// cannot be asked.
fn nm_interfaces() -> Result<Vec<String>, String> {
    let out = run(
        "host-unknown",
        "nmcli",
        &["-t", "-f", "DEVICE,STATE", "device"],
    )
    .map_err(|r| r.1)?;
    Ok(host::nm_active(&out))
}

fn protected_from(json: &serde_json::Value, default_route: Option<String>) -> Vec<String> {
    let mut list = addressed(json);
    if let Some(def) = default_route
        && !list.contains(&def)
    {
        list.push(def);
    }
    list
}

/// The NAT network's subnet, while it runs.
fn nat_subnet() -> Option<String> {
    let xml = try_run(
        "virsh",
        &["-c", CONNECT, "-q", "net-dumpxml", domain::NAT_NETWORK],
    )?;
    let at = xml.find("<ip address='")? + "<ip address='".len();
    let addr = &xml[at..];
    let addr = &addr[..addr.find('\'')?];
    let mut octets: Vec<&str> = addr.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    octets[3] = "0";
    Some(format!("{}/24", octets.join(".")))
}

impl Vms {
    /// What the running VMs (and `starting`) need forwarded.
    pub fn forwarding(
        &self,
        starting: Option<&VmConfig>,
    ) -> enzimos_server_vms::netpolicy::Forwarding {
        let states = self.states();
        let mut running: Vec<VmConfig> = self
            .configs()
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| {
                matches!(
                    states.get(&c.name),
                    Some(VmState::Running | VmState::Paused)
                )
            })
            .collect();
        if let Some(c) = starting {
            running.push(c.clone());
        }
        let nat = running.iter().any(|c| needs_forwarding(c).0);
        let mut bridges: Vec<String> = running
            .iter()
            .flat_map(|c| c.networks.iter())
            .filter_map(|n| match &n.mode {
                VmNetworkMode::Bridge { bridge } => Some(bridge.clone()),
                _ => None,
            })
            .collect();
        bridges.sort();
        bridges.dedup();
        enzimos_server_vms::netpolicy::Forwarding {
            nat: if nat {
                nat_subnet().map(|s| (domain::NAT_BRIDGE.to_owned(), s))
            } else {
                None
            },
            uplinks: uplinks().unwrap_or_default(),
            bridges,
        }
    }

    /// Brings Docker's exceptions in line with the running VMs.
    pub fn sync_forwarding(&self, starting: Option<&VmConfig>) {
        guard::sync_forwarding(&self.forwarding(starting));
    }
}

/// What the server uses a disk for, other than running from it; nothing
/// when it can go to a VM. Smart Pool members have the role `InUse`.
fn storage_use(
    role: &DiskRole,
    smart_pool: Option<&str>,
    in_use: impl FnOnce() -> Option<String>,
) -> Option<String> {
    match (role, smart_pool) {
        (_, Some("")) => Some("in a Smart Pool".into()),
        (_, Some(pool)) => Some(format!("in the pool {pool}")),
        (DiskRole::Pool { pool }, _) => Some(format!("in the pool {pool}")),
        (DiskRole::InUse { reason }, _) => Some(reason.clone()),
        _ => in_use(),
    }
}

/// Erase needs a complete inventory. Pool repairs still use readable VMs only.
pub(crate) fn refuse_vm_erase(storage: &StateFiles, id: &str) -> Result<(), Refusal> {
    check_new_disks(storage, [id])
}

pub(crate) fn check_new_disks<'a>(
    storage: &StateFiles,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<(), Refusal> {
    let mut error = None;
    let configs = Vms::system(storage.clone()).scan_configs(|_, why| error = Some(why));
    for id in ids {
        check_erase_scan(id, &configs, error.as_deref())?;
    }
    Ok(())
}

fn check_erase_scan(
    id: &str,
    configs: &[(VmConfig, VmPaths)],
    error: Option<&str>,
) -> Result<(), Refusal> {
    if let Some(why) = error {
        return Err(Refusal(
            "vm-unreadable",
            format!("Cannot check VM disks before erasing. Check {why}"),
        ));
    }
    for (config, _) in configs {
        for d in &config.disks {
            if let enzimos_server_protocol::VmDiskSource::Physical {
                disk_id,
                model,
                serial,
                ..
            } = &d.source
                && disk_id == id
            {
                return Err(Refusal(
                    "disk-not-empty",
                    format!(
                        "{model} {serial} is given to the VM {}; remove it there first",
                        config.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// From `docker.service`: puts the VMs' exceptions back after Docker
/// (re)started.
pub fn sync_forwarding_system() {
    Vms::system(StateFiles::system()).sync_forwarding(None);
}

/// Whether a configuration needs the NAT network or a host bridge.
pub fn needs_forwarding(config: &VmConfig) -> (bool, bool) {
    let nat = config
        .networks
        .iter()
        .any(|n| matches!(n.mode, VmNetworkMode::Nat));
    let bridge = config
        .networks
        .iter()
        .any(|n| matches!(n.mode, VmNetworkMode::Bridge { .. }));
    (nat, bridge)
}

/// The first `count` free disk ids.
pub fn next_disk_id(config: &VmConfig) -> String {
    (0..100)
        .map(|n| format!("disk{n}"))
        .find(|id| !config.disks.iter().any(|d| &d.id == id))
        .unwrap_or_else(|| "disk99".into())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// ZFS and btrfs pools hold VMs. An array merges separate disks' file
/// systems and has none of the volumes, snapshots and clones VMs use.
fn holds_vms(kind: PoolKind) -> bool {
    match kind {
        PoolKind::Zfs | PoolKind::Btrfs => true,
        PoolKind::Array => false,
    }
}

/// Devices bound to vfio-pci at boot: on vfio-pci without a running VM
/// holding them (libvirt binds the devices of running VMs itself).
/// SR-IOV virtual functions (`physfn.is_some()`) are bound to vfio-pci by the
/// SR-IOV udev rule, not by `BootOptions.vfio`, so they are excluded here.
/// Built-in graphics never goes back to the server's driver, so it counts
/// whenever that driver doesn't have it.
fn bound_at_boot(
    devices: &[PciDevice],
    states: &BTreeMap<String, VmState>,
    graphics: igd::Held,
) -> Vec<String> {
    let is_igd = |d: &PciDevice| igd::is_igd(&d.vendor_id, &d.address);
    devices
        .iter()
        .filter(|d| (d.driver == "vfio-pci" || is_igd(d)) && d.physfn.is_none())
        .filter(|d| {
            if is_igd(d) {
                return graphics != igd::Held::Server;
            }
            !d.used_by
                .iter()
                .any(|vm| matches!(states.get(vm), Some(VmState::Running | VmState::Paused)))
        })
        .map(|d| d.address.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_vm_is_not_an_empty_disk_list() {
        let result = check_erase_scan("wwn-1", &[], Some("VM desk on pool fast"));
        assert!(
            matches!(result, Err(Refusal("vm-unreadable", why)) if why.contains("desk") && why.contains("fast"))
        );
        assert!(check_erase_scan("wwn-1", &[], None).is_ok());
    }

    #[test]
    fn every_addressed_interface_is_protected_whatever_its_name() {
        let json = serde_json::json!([
            {"ifname": "lo", "addr_info": [{"scope": "host"}]},
            {"ifname": "br-mgmt", "addr_info": [{"scope": "global"}]},
            {"ifname": "br0", "addr_info": [{"scope": "global"}]},
            {"ifname": "br-0a1b2c3d4e5f", "addr_info": [{"scope": "global"}]},
            {"ifname": "docker0", "addr_info": [{"scope": "global"}]},
            {"ifname": "virbr-enzim", "addr_info": [{"scope": "global"}]},
            {"ifname": "enp3s0", "addr_info": []}
        ]);
        let protected = protected_from(&json, Some("enp3s0".into()));
        assert!(
            protected.contains(&"br-mgmt".into()),
            "a management bridge with another name"
        );
        assert!(protected.contains(&"enp3s0".into()), "the default route");
        assert!(!protected.contains(&"lo".into()));
        let nat = uplinks_from(&json);
        assert!(nat.contains(&"br-mgmt".into()) && nat.contains(&"br0".into()));
        assert!(
            !nat.iter()
                .any(|n| n == "docker0" || n == "br-0a1b2c3d4e5f" || n == "virbr-enzim")
        );
    }

    #[test]
    fn every_disk_the_server_uses_keeps_its_controller() {
        let member = DiskRole::InUse {
            reason: "Smart Pool member or recovery disk".into(),
        };
        let data = DiskRole::PlainData {
            filesystem: "ext4".into(),
            label: String::new(),
        };
        let used =
            |role, pool, open: Option<&str>| storage_use(role, pool, || open.map(str::to_owned));
        assert_eq!(
            used(&member, Some("tank"), None).as_deref(),
            Some("in the pool tank")
        );
        assert!(used(&member, None, None).is_some());
        assert!(used(&data, None, Some("sdb is in use at /mnt/usb")).is_some());
        assert_eq!(used(&data, None, None), None);
    }

    #[test]
    fn devices_on_vfio_count_as_bound_at_boot_unless_a_vm_holds_them() {
        let device = |address: &str, driver: &str, used_by: &[&str]| PciDevice {
            address: address.into(),
            vendor_id: "10de".into(),
            device_id: "1b80".into(),
            vendor: String::new(),
            name: String::new(),
            kind: enzimos_server_protocol::PciKind::Gpu,
            driver: driver.into(),
            iommu_group: None,
            host_use: None,
            path: String::new(),
            serial: String::new(),
            used_by: used_by.iter().map(|s| s.to_string()).collect(),
            boot_vga: false,
            physfn: None,
            sharing: None,
        };
        let mut vf = device("0000:00:02.1", "vfio-pci", &[]);
        vf.physfn = Some("0000:00:02.0".into());
        let devices = [
            device("0000:01:00.0", "vfio-pci", &[]),
            device("0000:02:00.0", "vfio-pci", &["win11"]),
            device("0000:03:00.0", "vfio-pci", &["linux"]),
            device("0000:04:00.0", "nouveau", &[]),
            vf,
        ];
        let states = BTreeMap::from([
            ("win11".to_string(), VmState::Running),
            ("linux".to_string(), VmState::Stopped),
        ]);
        // A binding removed from the configuration still shows as active, so
        // the restart it needs stays visible. Idle SR-IOV VFs are excluded.
        assert_eq!(
            bound_at_boot(&devices, &states, igd::Held::Server),
            ["0000:01:00.0", "0000:03:00.0"]
        );
    }
}
