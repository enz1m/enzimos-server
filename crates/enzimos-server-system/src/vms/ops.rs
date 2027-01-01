//! VM operations. Each plans everything it will do (the commands it will run, what changes, what
//! is erased, warnings) and re-checks the VM before changing anything: a plan applies only to the
//! VM it was made for (its UUID, dataset identity and configuration, see `guard::generation`),
//! and destructive steps need libvirt to confirm the VM is stopped.

use std::collections::BTreeMap;
use std::path::Path;

use enzimos_server_protocol::{
    BootOptions, PciKind, PoolKind, VmConfig, VmDiskSource, VmFirmware, VmImageFormat, VmPci,
    VmState,
};
use enzimos_server_vms::layout::{self, LIBRARY_MARKER, LIBRARY_PATH, VmPaths};
use enzimos_server_vms::names::{new_mac, new_uuid, snapshot_id, valid_label, valid_vm_name};
use enzimos_server_vms::{bootopts, domain, host, igd, passthrough, validate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::guard::{self, hold};
use super::{Vms, media, refusal, run_command, trust, virsh};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::storage::{param_str, run, try_run};

type Commands = Vec<Vec<String>>;

pub(super) fn blocking<F>(f: F) -> RunFuture
where
    F: FnOnce() -> Result<Value, Refusal> + Send + 'static,
{
    Box::pin(async move {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
    })
}

fn from_plan<T: serde::de::DeserializeOwned>(plan: &Value, key: &str) -> Result<T, Refusal> {
    serde_json::from_value(plan[key].clone())
        .map_err(|e| Refusal("plan-invalid", format!("{key}: {e}")))
}

fn run_all(code: &'static str, commands: &Commands) -> Result<(), Refusal> {
    for c in commands {
        run_command(code, c)?;
    }
    Ok(())
}

fn running(state: VmState) -> bool {
    matches!(
        state,
        VmState::Running | VmState::Paused | VmState::ShuttingDown
    )
}

fn taken_macs(vms: &Vms, except: &str) -> Vec<String> {
    vms.configs()
        .into_iter()
        .filter(|(c, _)| c.name != except)
        .flat_map(|(c, _)| c.networks.into_iter().map(|n| n.mac))
        .collect()
}

fn fill_macs(config: &mut VmConfig, mut taken: Vec<String>) {
    for nic in &mut config.networks {
        if nic.mac.is_empty() {
            nic.mac = new_mac(&taken);
        }
        taken.push(nic.mac.clone());
    }
}

/// A name a new VM may take: valid, not used, not being created by other work, not on any pool's
/// disk already. `held` is true when the caller holds the name's reservation itself.
fn name_free(vms: &Vms, name: &str, pool: &str, held: bool) -> Result<(), Refusal> {
    if !valid_vm_name(name) {
        return Err(Refusal(
            "request-invalid",
            "a VM's name is lowercase letters, digits and dashes, starting with a letter".into(),
        ));
    }
    let listed =
        vms.configs().iter().any(|(c, _)| c.name == name) || vms.states().contains_key(name);
    let reserved = || -> Result<bool, Refusal> {
        Ok(vms
            .storage
            .durable_checked()?
            .vm_disks
            .iter()
            .any(|v| v.vm == name))
    };
    // A cut between reserving the disks and publishing the VM can leave
    // just the claim. Retry the normal scan now that its pool is open.
    let mut claimed = reserved()?;
    if !listed && !held && claimed {
        super::disks::remember(&vms.storage)?;
        claimed = reserved()?;
    }
    let listed = listed || claimed;
    if taken(listed, vms.guards.reserved(name), held) {
        return Err(Refusal("name-taken", format!("a VM named {name} exists")));
    }
    if let Ok(paths) = vms.paths(pool, name)
        && std::fs::symlink_metadata(paths.dir()).is_ok()
    {
        return Err(Refusal(
            "name-taken",
            format!("{} exists; remove it or choose another name", paths.dir()),
        ));
    }
    if let trust::Root::Foreign(why) = trust::root_state(pool) {
        return Err(Refusal(
            "vm-root-untrusted",
            format!("{pool}/vms cannot be used: {why}. Import its VMs first."),
        ));
    }
    Ok(())
}

fn taken(listed: bool, reserved: bool, held: bool) -> bool {
    listed || (reserved && !held)
}

/// Plans PCI passthrough for `config`: the whole group closure, never a
/// device the server needs, and the server's own screen only when the
/// administrator confirmed losing it. ROMs are bound to their content.
fn plan_pci(vms: &Vms, config: &mut VmConfig, before: &[VmPci]) -> Result<Vec<String>, Refusal> {
    if config.pci.is_empty() {
        config.console_loss_accepted = false;
        return Ok(Vec::new());
    }
    let roms: BTreeMap<String, String> = config
        .pci
        .iter()
        .map(|p| (p.address.clone(), p.rom.clone()))
        .collect();
    let chosen: Vec<String> = config.pci.iter().map(|p| p.address.clone()).collect();
    let kvm = host::kvm(Path::new("/"));
    let groups = host::iommu_groups(Path::new("/"), &kvm.vendor);
    let devices = vms.pci_devices(&vms.configs())?;
    for p in &config.pci {
        // Never a different card under the address of a chosen one.
        if (!p.path.is_empty() || before.iter().any(|b| b.address == p.address))
            && let Some(d) = devices.iter().find(|d| d.address == p.address)
        {
            passthrough::check_same(p, d).map_err(refusal)?;
        }
    }
    let mut plan = passthrough::plan(&config.name, &chosen, &devices, &groups).map_err(refusal)?;
    if plan.devices.iter().any(has_igd) && igd::held(Path::new("/")) == igd::Held::Server {
        plan.warnings.push(format!(
            "{} can't start yet. {RESERVE_GRAPHICS}",
            config.name
        ));
    }
    if plan.console_loss && !config.console_loss_accepted {
        return Err(Refusal(
            "console-loss-unconfirmed",
            "a device that shows the server's own screen goes to this VM; confirm that the screen stays dark while it runs".into(),
        ));
    }
    config.pci = plan
        .devices
        .into_iter()
        .map(|mut d| {
            d.rom = roms.get(&d.address).cloned().unwrap_or_default();
            d
        })
        .collect();
    media::bind_roms(&mut config.pci, before)?;
    Ok(plan.warnings)
}

// A reviewed PCI group must not grow silently between planning and applying.
fn recheck_devices(
    vms: &Vms,
    config: &VmConfig,
    old: Option<&VmConfig>,
    plan: &Value,
) -> Result<(), Refusal> {
    if let Some(warning) = super::disks::warning(&vms.storage, config, old)?
        && plan["vmPoolWarning"] != warning
    {
        return Err(Refusal("plan-stale", warning));
    }
    validate::check(config, &vms.host_view(&config.name)).map_err(refusal)?;
    if old.is_none_or(|c| {
        config.pci != c.pci || config.console_loss_accepted != c.console_loss_accepted
    }) {
        let mut live = config.clone();
        plan_pci(vms, &mut live, old.map_or(&[], |c| c.pci.as_slice()))?;
        if live.pci != config.pci {
            return Err(Refusal(
                "plan-stale",
                "The PCI devices changed. Review them again.".into(),
            ));
        }
    }
    if old.is_none_or(|c| config.usb != c.usb) {
        vms.usb_problem(&config.name, &config.usb)?;
    }
    Ok(())
}

/// The firmware and TPM files a VM needs. New UEFI variables for a VM that must not share
/// another's, enrolled and checked for Secure Boot.
pub fn fresh_firmware(config: &VmConfig, paths: &VmPaths) -> Result<(), Refusal> {
    run_all("vm-firmware-failed", &firmware_commands(config, paths))?;
    if config.firmware == VmFirmware::UefiSecureBoot {
        verify_secure_boot(paths)?;
    }
    Ok(())
}

fn firmware_commands(config: &VmConfig, paths: &VmPaths) -> Commands {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let mut out = Vec::new();
    match config.firmware {
        VmFirmware::Bios => {}
        VmFirmware::Uefi => out.push(s(&[
            "install",
            "-m",
            "0600",
            domain::OVMF_VARS,
            &paths.nvram(),
        ])),
        // A variable store with Secure Boot on and Microsoft's keys enrolled,
        // the 2011 and 2023 ones (Windows and shim-signed Linux start).
        VmFirmware::UefiSecureBoot => out.push(s(&[
            "virt-fw-vars",
            "--input",
            domain::OVMF_VARS,
            "--output",
            &paths.nvram(),
            "--secure-boot",
            "--enroll-redhat",
            "--microsoft-kek",
            "all",
            "--microsoft-db",
            "all",
        ])),
    }
    if config.tpm {
        // swtpm runs as tss and keeps the TPM's state here.
        out.push(s(&[
            "install",
            "-d",
            "-m",
            "0700",
            "-o",
            "tss",
            "-g",
            "tss",
            &paths.tpm(),
        ]));
    }
    out
}

/// After writing Secure Boot variables: Secure Boot is on and Microsoft's
/// keys are enrolled, or the change fails.
fn verify_secure_boot(paths: &VmPaths) -> Result<(), Refusal> {
    let nvram = paths.nvram();
    let print = |extra: &[&str]| {
        let mut args = vec!["--input", nvram.as_str(), "--print"];
        args.extend_from_slice(extra);
        run("vm-firmware-failed", "virt-fw-vars", &args)
    };
    // The plain listing shows the switch; only the verbose one names the certificates.
    let (plain, verbose) = (print(&[])?, print(&["--verbose"])?);
    secure_boot_enrolled(&plain, &verbose)
        .then_some(())
        .ok_or_else(|| {
            Refusal(
                "vm-firmware-failed",
                "the VM's UEFI variables do not have Secure Boot on with Microsoft's keys".into(),
            )
        })
}

pub fn secure_boot_enrolled(plain: &str, verbose: &str) -> bool {
    let on = plain.lines().any(|l| {
        let mut parts = l.splitn(2, ':');
        parts.next().is_some_and(|n| n.trim() == "SecureBootEnable")
            && parts.next().is_some_and(|v| v.trim() == "bool: ON")
    });
    let microsoft = verbose
        .lines()
        .any(|l| l.trim_start().starts_with("subject CN=Microsoft"));
    on && microsoft
}

fn summary(config: &VmConfig) -> Vec<String> {
    let cpus = validate::vcpus(config);
    let mut out = vec![format!(
        "{cpus} virtual CPU{}, {} memory",
        if cpus == 1 { "" } else { "s" },
        gib(config.memory.max_bytes)
    )];
    for d in &config.disks {
        out.push(match &d.source {
            VmDiskSource::Volume { size_bytes, .. } => {
                format!("{}: a virtual disk of {}", d.id, gib(*size_bytes))
            }
            VmDiskSource::Physical { model, serial, .. } => {
                format!("{}: the physical disk {model} {serial}", d.id)
            }
        });
    }
    out
}

fn gib(bytes: u64) -> String {
    let g = bytes as f64 / enzimos_server_vms::GIB as f64;
    if (g - g.round()).abs() < 0.01 {
        format!("{} GiB", g.round())
    } else {
        format!("{g:.1} GiB")
    }
}

fn same_vm(vms: &Vms, plan: &Value) -> Result<(VmConfig, VmPaths), Refusal> {
    let name = param_str(&plan["vm"], "name")?;
    let (config, paths) = vms.find(name)?;
    let uuid = plan["vm"]["uuid"].as_str().unwrap_or_default();
    let generation = plan["generation"].as_str().unwrap_or_default();
    if config.uuid != uuid || guard::generation(&paths)? != generation {
        return Err(Refusal(
            "plan-stale",
            format!("{name} changed or was replaced since this plan; plan again"),
        ));
    }
    Ok((config, paths))
}

/// Builds a new VM in a staging dataset and publishes it under its name;
/// on failure only the staging dataset goes.
pub fn build_staged(
    vms: &Vms,
    config: &VmConfig,
    build: impl FnOnce(&VmPaths) -> Result<(), Refusal>,
) -> Result<VmPaths, Refusal> {
    let kind = vms.pool_kind(&config.pool)?;
    vms.ensure_root(&config.pool)?;
    let staging = guard::staging_name();
    let stage = VmPaths::new(kind, &config.pool, &staging);
    let built = build(&stage)
        .and_then(|()| {
            super::write_private(
                &stage.config(),
                &serde_json::to_vec_pretty(config).expect("configs serialize"),
            )
        })
        .and_then(|()| seal(&stage));
    if let Err(e) = built {
        guard::discard(kind, &config.pool, &staging);
        return Err(e);
    }
    if let Err(e) = super::disks::publish(&vms.storage, config, || {
        guard::publish(kind, &config.pool, &staging, &config.name)
    }) {
        guard::discard(kind, &config.pool, &staging);
        return Err(e);
    }
    let paths = VmPaths::new(kind, &config.pool, &config.name);
    // ZFS waits for its disks itself.
    let on_disk = match kind {
        PoolKind::Zfs => Ok(()),
        _ => crate::storage::settle(None, Path::new(&paths.dir())),
    };
    if let Err(e) = on_disk.and_then(|()| vms.define(config, &paths)) {
        for c in paths.destroy() {
            let _ = run_command("internal", &c);
        }
        return Err(e);
    }
    Ok(paths)
}

/// Seals a VM's directory: see [`trust::seal_vm`].
pub fn seal(paths: &VmPaths) -> Result<(), Refusal> {
    trust::seal_vm(Path::new(&paths.dir()), Some((0, trust::vm_group()?)))
}

/// `vm-create`: `{config}`.
pub struct VmCreate(pub Vms);

impl Provider for VmCreate {
    fn name(&self) -> &'static str {
        "vm-create"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let mut config: VmConfig = serde_json::from_value(params["config"].clone())
            .map_err(|e| Refusal("request-invalid", format!("config: {e}")))?;
        vms.require_kvm()?;
        let kind = vms.pool_kind(&config.pool)?;
        vms.storage.require_open(&config.pool)?;
        name_free(vms, &config.name, &config.pool, false)?;
        if config.uuid.is_empty() {
            config.uuid = new_uuid();
        }
        config.created_at = super::now();
        config.template = false;
        let taken = taken_macs(vms, &config.name);
        fill_macs(&mut config, taken);
        let mut warnings =
            validate::check(&config, &vms.host_view(&config.name)).map_err(refusal)?;
        warnings.extend(plan_pci(vms, &mut config, &[])?);
        vms.usb_problem(&config.name, &config.usb)?;
        media::bind_drives(&mut config.cdroms, &[])?;
        let paths = VmPaths::new(kind, &config.pool, &config.name);
        let import = super::import::plan(&params["import"], &config)?;
        if let Some(file) = import["name"].as_str() {
            warnings.push(format!(
                "Import {file} into the first disk. The library copy is retained."
            ));
        }
        let mut commands = paths.create_commands(&config.disks, true);
        commands.extend(firmware_commands(&config, &paths));
        Ok(json!({
            "import": import,
            "vmPoolWarning": super::disks::warning(&vms.storage, &config, None)?,
            "vm": { "name": config.name, "action": "create", "pool": config.pool },
            "config": config,
            "changes": summary(&config),
            "commands": commands,
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let config: VmConfig = from_plan(&plan, "config")?;
            let _name = vms.guards.reserve(&config.name)?;
            name_free(&vms, &config.name, &config.pool, true)
                .map_err(|e| Refusal("plan-stale", e.1))?;
            recheck_devices(&vms, &config, None, &plan)?;
            super::jobs::save_turn(&config, super::jobs::Turn::Off)?;
            progress("creating");
            build_staged(&vms, &config, |stage| {
                run_all(
                    "vm-create-failed",
                    &stage.create_commands(&config.disks, true),
                )?;
                if !plan["import"].is_null() {
                    progress("importing");
                    super::import::run(&plan["import"], &config, stage)?;
                }
                run_all("vm-create-failed", &firmware_commands(&config, stage))?;
                if config.firmware == VmFirmware::UefiSecureBoot {
                    verify_secure_boot(stage)?;
                }
                Ok(())
            })?;
            Ok(json!({ "name": config.name }))
        })
    }
}

fn cdrom_targets(config: &VmConfig) -> Vec<String> {
    let sd = config
        .disks
        .iter()
        .filter(|d| d.bus != enzimos_server_protocol::VmDiskBus::Virtio)
        .count();
    (0..config.cdroms.len())
        .map(|i| {
            let n = sd + i;
            if n < 26 {
                format!("sd{}", (b'a' + n as u8) as char)
            } else {
                format!(
                    "sd{}{}",
                    (b'a' + (n / 26 - 1) as u8) as char,
                    (b'a' + (n % 26) as u8) as char
                )
            }
        })
        .collect()
}

/// What changing `old` to `new` involves.
#[derive(Debug, Default, PartialEq)]
pub struct Diff {
    pub changes: Vec<String>,
    pub storage: Commands,
    pub live: Commands,
    pub erases: Vec<String>,
    pub hardware: bool,
}

/// How large a disk really is.
fn disk_size(paths: &VmPaths, id: &str, format: VmImageFormat) -> Result<u64, Refusal> {
    let unknown = |e: String| Refusal("vm-update-failed", format!("Unknown size for {id}: {e}"));
    let path = paths.volume_path(id, format);
    match (paths.kind, format) {
        (PoolKind::Zfs, _) => {
            let volume = paths.volume_dataset(id);
            let args = ["get", "-Hp", "-o", "value", "volsize", volume.as_str()];
            let size = run("vm-update-failed", "zfs", &args)?;
            size.trim().parse().map_err(|_| unknown(size))
        }
        (_, VmImageFormat::Raw) => {
            let file = std::fs::metadata(path).map_err(|e| unknown(e.to_string()))?;
            Ok(file.len())
        }
        (_, VmImageFormat::Qcow2) => {
            // A running VM holds a lock on the image.
            let args = ["info", "-U", "--output=json", "-f", "qcow2", path.as_str()];
            let info = run("vm-update-failed", "qemu-img", &args)?;
            let info: Value = serde_json::from_str(&info).map_err(|e| unknown(e.to_string()))?;
            info["virtual-size"]
                .as_u64()
                .ok_or_else(|| unknown(info.to_string()))
        }
    }
}

/// Raises the sizes in `config` to what the disks really have: growing a disk can have been cut off
/// before its new size was saved. Returns whether any was wrong.
pub(crate) fn match_sizes(config: &mut VmConfig, paths: &VmPaths) -> Result<bool, Refusal> {
    let mut wrong = false;
    for disk in &mut config.disks {
        if let VmDiskSource::Volume { size_bytes, format } = &mut disk.source {
            let actual = disk_size(paths, &disk.id, *format)?;
            if actual < *size_bytes {
                return Err(Refusal(
                    "vm-backup-failed",
                    format!(
                        "Disk {} is smaller than its setting ({actual} instead of {size_bytes} bytes). Check the disk before backing up.",
                        disk.id
                    ),
                ));
            }
            if actual > *size_bytes && enzimos_server_vms::validate::valid_disk_size(actual) {
                wrong = true;
                *size_bytes = actual;
            }
        }
    }
    Ok(wrong)
}

// A previous grow can have reached storage but not vm.json.
fn check_growth(current: &mut VmConfig, new: &VmConfig, paths: &VmPaths) -> Result<bool, Refusal> {
    let mut repaired = false;
    for disk in &mut current.disks {
        let VmDiskSource::Volume { size_bytes, format } = &mut disk.source else {
            continue;
        };
        let Some(next) = new.disks.iter().find(|d| d.id == disk.id) else {
            continue;
        };
        let VmDiskSource::Volume {
            size_bytes: target, ..
        } = next.source
        else {
            continue;
        };
        if target <= *size_bytes {
            continue;
        }
        let actual = disk_size(paths, &disk.id, *format)?;
        if actual > target {
            *size_bytes = actual;
            repaired = true;
        }
    }
    Ok(repaired)
}

pub fn diff(old: &VmConfig, new: &VmConfig, paths: &VmPaths) -> Result<Diff, Refusal> {
    let mut d = Diff::default();
    if new.name != old.name || new.uuid != old.uuid || new.pool != old.pool {
        return Err(Refusal(
            "request-invalid",
            "a VM's name and pool cannot change; clone it instead".into(),
        ));
    }
    for disk in &new.disks {
        match old.disks.iter().find(|o| o.id == disk.id) {
            None => {
                d.changes.push(match &disk.source {
                    VmDiskSource::Volume { size_bytes, .. } => {
                        format!("Add {}: a new {} disk", disk.id, gib(*size_bytes))
                    }
                    VmDiskSource::Physical { model, serial, .. } => {
                        format!("Add {}: the physical disk {model} {serial}", disk.id)
                    }
                });
                d.storage.extend(paths.volume_create(disk));
                d.hardware = true;
            }
            Some(o) => {
                match (&o.source, &disk.source) {
                    (
                        VmDiskSource::Volume {
                            size_bytes: a,
                            format: fa,
                        },
                        VmDiskSource::Volume {
                            size_bytes: b,
                            format: fb,
                        },
                    ) => {
                        if fa != fb {
                            return Err(Refusal(
                                "request-invalid",
                                format!("{}: the image format cannot change", disk.id),
                            ));
                        }
                        if b < a {
                            return Err(Refusal(
                                "disk-shrink",
                                format!(
                                    "{}: disks can only grow; shrinking would cut off the guest's data",
                                    disk.id
                                ),
                            ));
                        }
                        if b > a {
                            d.changes.push(format!(
                                "Grow {} from {} to {}",
                                disk.id,
                                gib(*a),
                                gib(*b)
                            ));
                            d.storage.extend(paths.volume_resize(disk, *b));
                            d.hardware = true;
                        }
                    }
                    (a, b) if a != b => {
                        return Err(Refusal(
                            "request-invalid",
                            format!(
                                "{}: remove the disk and add a new one to change what it is",
                                disk.id
                            ),
                        ));
                    }
                    _ => {}
                }
                if o.bus != disk.bus {
                    d.changes
                        .push(format!("Attach {} as {:?}", disk.id, disk.bus));
                    d.hardware = true;
                }
            }
        }
    }
    for o in &old.disks {
        if !new.disks.iter().any(|n| n.id == o.id) {
            d.hardware = true;
            match &o.source {
                VmDiskSource::Volume { size_bytes, .. } => {
                    d.changes.push(format!(
                        "Remove {} and erase it ({})",
                        o.id,
                        gib(*size_bytes)
                    ));
                    d.erases.push(o.id.clone());
                    d.storage.extend(paths.volume_remove(o));
                }
                VmDiskSource::Physical { model, serial, .. } => {
                    d.changes.push(format!(
                        "Give the physical disk {model} {serial} back to the server"
                    ));
                }
            }
        }
    }
    if new.cdroms.len() != old.cdroms.len() {
        d.changes
            .push(format!("{} CD/DVD drives", new.cdroms.len()));
        d.hardware = true;
    } else {
        let targets = cdrom_targets(new);
        for ((o, n), target) in old.cdroms.iter().zip(&new.cdroms).zip(targets) {
            if o.iso == n.iso {
                continue;
            }
            let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
            if n.iso.is_empty() {
                d.changes.push(format!("Eject {}", o.iso));
                d.live.push(s(&[
                    "virsh",
                    "-c",
                    "qemu:///system",
                    "change-media",
                    &new.name,
                    &target,
                    "--eject",
                    "--live",
                    "--force",
                ]));
            } else {
                d.changes.push(format!("Insert {}", n.iso));
                d.live.push(s(&[
                    "virsh",
                    "-c",
                    "qemu:///system",
                    "change-media",
                    &new.name,
                    &target,
                    &format!("{LIBRARY_PATH}/{}", n.iso),
                    "--insert",
                    "--live",
                    "--force",
                ]));
            }
        }
    }
    let m = (&old.memory, &new.memory);
    if (m.0.max_bytes, m.0.balloon, m.0.hugepages) != (m.1.max_bytes, m.1.balloon, m.1.hugepages) {
        d.changes.push(format!("Memory: {}", gib(m.1.max_bytes)));
        d.hardware = true;
    } else if m.0.current_bytes != m.1.current_bytes {
        d.changes
            .push(format!("Give the guest {} now", gib(m.1.current_bytes)));
        d.live.push(vec![
            "virsh".into(),
            "-c".into(),
            "qemu:///system".into(),
            "setmem".into(),
            new.name.clone(),
            format!("{}KiB", m.1.current_bytes / 1024),
            "--live".into(),
        ]);
    }
    let same =
        |a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| format!("{a:?}") == format!("{b:?}");
    let hardware_fields: [(&str, bool); 11] = [
        ("Processors", same(&old.cpu, &new.cpu)),
        ("Firmware", old.firmware == new.firmware),
        ("TPM", old.tpm == new.tpm),
        ("Network adapters", same(&old.networks, &new.networks)),
        ("PCI devices", same(&old.pci, &new.pci)),
        ("Mediated GPUs", same(&old.mdev, &new.mdev)),
        ("USB devices", same(&old.usb, &new.usb)),
        ("3D graphics", same(&old.graphics, &new.graphics)),
        (
            "Shared folders",
            same(&old.shared_folders, &new.shared_folders),
        ),
        ("Guest system", old.os == new.os),
        ("Template", old.template == new.template),
    ];
    for (what, unchanged) in hardware_fields {
        if !unchanged {
            d.changes.push(format!("{what} change"));
            d.hardware = true;
        }
    }
    if old.firmware == VmFirmware::Bios && new.firmware != VmFirmware::Bios {
        d.storage.extend(firmware_commands(
            &VmConfig {
                tpm: false,
                ..new.clone()
            },
            paths,
        ));
    }
    if old.firmware == VmFirmware::Uefi && new.firmware == VmFirmware::UefiSecureBoot {
        // The plain variable store has no keys enrolled: Secure Boot would only be claimed. Start
        // the variables over with the keys, keeping the old ones beside them.
        d.changes.push(
            "Turn on Secure Boot: the VM's UEFI settings start over with Microsoft's keys enrolled; the old ones are kept as nvram.fd.before-secure-boot".into(),
        );
        d.storage.push(vec![
            "cp".into(),
            "-f".into(),
            "--".into(),
            paths.nvram(),
            format!("{}.before-secure-boot", paths.nvram()),
        ]);
        d.storage.extend(firmware_commands(
            &VmConfig {
                tpm: false,
                ..new.clone()
            },
            paths,
        ));
    }
    if !old.tpm && new.tpm {
        d.storage.extend(firmware_commands(
            &VmConfig {
                firmware: VmFirmware::Bios,
                ..new.clone()
            },
            paths,
        ));
    }
    if old.description != new.description {
        d.changes.push("Description".into());
    }
    if old.autostart != new.autostart {
        d.changes.push(if new.autostart.enabled {
            format!(
                "Start with the server (order {}, then wait {} s)",
                new.autostart.order, new.autostart.delay_seconds
            )
        } else {
            "Do not start with the server".into()
        });
    }
    if old.backup_schedule != new.backup_schedule {
        d.changes.push(match &new.backup_schedule {
            Some(s) => format!(
                "Back up {:?} at {}:00 to {}, keeping {}",
                s.frequency, s.hour, s.pool, s.keep
            )
            .replace("Daily", "daily")
            .replace("Weekly", "weekly"),
            None => "No scheduled backups".into(),
        });
    }
    Ok(d)
}

/// `vm-update`: `{name, config}`.
pub struct VmUpdate(pub Vms);

impl Provider for VmUpdate {
    fn name(&self) -> &'static str {
        "vm-update"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let (old, paths) = vms.find(name)?;
        let generation = guard::generation(&paths)?;
        let mut new: VmConfig = serde_json::from_value(params["config"].clone())
            .map_err(|e| Refusal("request-invalid", format!("config: {e}")))?;
        new.created_at = old.created_at;
        let taken = taken_macs(vms, name);
        fill_macs(&mut new, taken);
        let mut warnings = validate::check(&new, &vms.host_view(name)).map_err(refusal)?;
        if new.pci != old.pci || new.console_loss_accepted != old.console_loss_accepted {
            warnings.extend(plan_pci(vms, &mut new, &old.pci)?);
        }
        if new.usb != old.usb {
            vms.usb_problem(&new.name, &new.usb)?;
        }
        media::bind_drives(&mut new.cdroms, &old.cdroms)?;
        let d = diff(&old, &new, &paths)?;
        if d.changes.is_empty() {
            return Err(Refusal("no-change", "nothing changes".into()));
        }
        let stopped = guard::confirmed_stopped(name)?;
        if d.hardware && !stopped {
            return Err(Refusal(
                "vm-running",
                format!("shut down {name} first to change its hardware"),
            ));
        }
        if !stopped
            && let Some(drive) = new
                .cdroms
                .iter()
                .find(|c| !c.iso.is_empty() && c.sha256.is_empty())
        {
            return Err(Refusal(
                "iso-not-ready",
                format!(
                    "{} is still downloading; insert it once it has arrived",
                    drive.iso
                ),
            ));
        }
        let mut plan = json!({
            "vm": { "name": name, "action": "update", "uuid": old.uuid },
            "generation": generation,
            "config": new,
            "changes": d.changes,
            "commands": d.storage,
            "live": if stopped { Vec::new() } else { d.live },
            "hardware": d.hardware,
            "warnings": warnings,
        });
        // Unchanged plans must still match the agent permission allowlist exactly.
        if let Some(warning) = super::disks::warning(&vms.storage, &new, Some(&old))? {
            plan["vmPoolWarning"] = json!(warning);
        }
        if !d.erases.is_empty() {
            plan["erases"] = json!(d.erases.join(", "));
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            let (mut current, paths) = same_vm(&vms, &plan)?;
            let config: VmConfig = from_plan(&plan, "config")?;
            recheck_devices(&vms, &config, Some(&current), &plan)?;
            let d = diff(&current, &config, &paths)?;
            let planned: Commands = from_plan(&plan, "commands")?;
            if d.storage != planned {
                return Err(Refusal(
                    "plan-stale",
                    format!("{name} changed since this plan; plan again"),
                ));
            }
            let stopped = guard::confirmed_stopped(&name)?;
            if d.hardware && !stopped {
                return Err(Refusal(
                    "vm-running",
                    format!("{name} started since this plan; shut it down first"),
                ));
            }
            if check_growth(&mut current, &config, &paths)? {
                vms.write_config(&paths, &current)?;
                return Err(Refusal(
                    "disk-shrink",
                    "A disk is already larger than requested. Its saved size has been corrected. Refresh and try again.".into(),
                ));
            }
            progress("changing");
            run_all("vm-update-failed", &d.storage)?;
            if !d.storage.is_empty() {
                seal(&paths)?;
            }
            if config.firmware == VmFirmware::UefiSecureBoot
                && current.firmware != VmFirmware::UefiSecureBoot
            {
                verify_secure_boot(&paths)?;
            }
            if !stopped {
                // Media going into a running VM are checked first.
                for drive in config
                    .cdroms
                    .iter()
                    .filter(|c| !c.iso.is_empty() && !c.sha256.is_empty())
                {
                    if media::sha256_of(&drive.iso)? != drive.sha256 {
                        return Err(Refusal(
                            "iso-changed",
                            format!("{} changed since it was chosen", drive.iso),
                        ));
                    }
                }
                run_all("vm-update-failed", &d.live)?;
            }
            if stopped && !current.autostart.enabled && config.autostart.enabled {
                super::jobs::save_turn(&config, super::jobs::Turn::Off)?;
            }
            vms.write_config(&paths, &config)?;
            // Clean up any mediated GPU sysfs instances removed from this VM.
            let removed_mdevs: Vec<String> = current
                .mdev
                .iter()
                .filter(|old_m| {
                    !old_m.uuid.is_empty()
                        && !config.mdev.iter().any(|new_m| new_m.uuid == old_m.uuid)
                })
                .map(|m| m.uuid.clone())
                .collect();
            remove_mdev_instances(Path::new("/"), &removed_mdevs);
            vms.define(&config, &paths)?;
            Ok(json!({ "name": config.name }))
        })
    }
}

const POWER: &[&str] = &[
    "start",
    "shutdown",
    "cancel-start",
    "force-off",
    "reboot",
    "reset",
    "pause",
    "resume",
];

const RESERVE_GRAPHICS: &str = "The server still uses its built-in graphics. Reserve it for VMs under System devices, then restart the server.";

fn has_igd(d: &VmPci) -> bool {
    igd::is_igd(&d.vendor_id, &d.address)
}

/// Hands the reserved built-in graphics to vfio-pci, where it stays until the server restarts.
/// The server's screen goes dark with it, so the programs that draw on it stop first.
fn take_graphics() -> Result<(), Refusal> {
    match igd::held(Path::new("/")) {
        igd::Held::Vfio => return Ok(()),
        igd::Held::Server => {
            return Err(Refusal("graphics-not-reserved", RESERVE_GRAPHICS.into()));
        }
        igd::Held::Reserved => {}
    }
    let code = "vm-start-failed";
    run(code, "modprobe", &["vfio-pci"])?;
    run(
        code,
        "systemctl",
        &[
            "stop",
            "enzimos-server-console.service",
            "getty@tty1.service",
        ],
    )?;
    let device = format!("/sys/bus/pci/devices/{}", igd::ADDRESS);
    let put = |path: &str, text: &str| {
        std::fs::write(path, text).map_err(|e| Refusal(code, format!("{path}: {e}")))
    };
    put(&format!("{device}/driver_override"), "vfio-pci")?;
    let bound = put("/sys/bus/pci/drivers_probe", igd::ADDRESS);
    if igd::held(Path::new("/")) == igd::Held::Vfio {
        return Ok(());
    }
    put(&format!("{device}/driver_override"), igd::RESERVED)?;
    let _ = run(
        code,
        "systemctl",
        &["start", "enzimos-server-console.service"],
    );
    bound?;
    Err(Refusal(
        code,
        "the built-in graphics could not be prepared for the VM".into(),
    ))
}

/// Everything a start needs, checked against the host as it is now: the configuration validates
/// against live inventory (physical disks still free and the same disk, names, MACs), media hold
/// the bytes they were given, passthrough devices form the same safe group closure, USB matches
/// are unambiguous and harmless, and no roll back was interrupted.
pub fn start_checks(vms: &Vms, config: &VmConfig, paths: &VmPaths) -> Result<(), Refusal> {
    vms.require_kvm()?;
    if config.template {
        return Err(Refusal(
            "vm-template",
            format!(
                "{} is a template; create a VM from it to run it",
                config.name
            ),
        ));
    }
    vms.storage.require_open(&config.pool)?;
    guard::require_rolled_back(paths)?;
    validate::check(config, &vms.host_view(&config.name)).map_err(refusal)?;
    let configured: Vec<String> = config.pci.iter().map(|p| p.address.clone()).collect();
    if config.pci.iter().any(has_igd) {
        if igd::held(Path::new("/")) == igd::Held::Server {
            return Err(Refusal("graphics-not-reserved", RESERVE_GRAPHICS.into()));
        }
        if config.pci.iter().any(|d| has_igd(d) && d.rom.is_empty())
            && !Path::new(igd::HELPER_ROM).exists()
        {
            return Err(Refusal(
                "graphics-helper-missing",
                "This server doesn't have the package enzimos-igd-rom, which built-in graphics need in a VM. Install it, or choose your own ROM file for the graphics in the VM's hardware.".into(),
            ));
        }
        if config.firmware == VmFirmware::Bios {
            return Err(Refusal(
                "graphics-needs-uefi",
                "The server's built-in graphics works only in a VM with UEFI firmware.".into(),
            ));
        }
    }
    if !configured.is_empty() {
        let kvm = host::kvm(Path::new("/"));
        let groups = host::iommu_groups(Path::new("/"), &kvm.vendor);
        let configs = vms.configs();
        let devices = vms.pci_devices(&configs)?;
        // First, so that a changed device isn't refused for what is there now.
        let states = vms.states();
        let running_with = |address: &str| {
            configs
                .iter()
                .find(|(c, _)| {
                    c.name != config.name
                        && running(states.get(&c.name).copied().unwrap_or(VmState::Stopped))
                        && c.pci.iter().any(|p| p.address == address)
                })
                .map(|(c, _)| c.name.clone())
        };
        passthrough::check_start(&config.name, &config.pci, &devices, running_with)
            .map_err(refusal)?;
        let plan =
            passthrough::plan(&config.name, &configured, &devices, &groups).map_err(refusal)?;
        let mut now: Vec<String> = plan.devices.iter().map(|d| d.address.clone()).collect();
        let mut was = configured.clone();
        now.sort();
        was.sort();
        if now != was {
            return Err(Refusal(
                "passthrough-changed",
                format!(
                    "the devices that must go with {}'s PCI devices changed ({}); choose them again",
                    config.name,
                    now.join(", ")
                ),
            ));
        }
        if plan.console_loss && !config.console_loss_accepted {
            return Err(Refusal(
                "console-loss-unconfirmed",
                "confirm that the server's screen stays dark while this VM runs".into(),
            ));
        }
    }
    vms.usb_problem(&config.name, &config.usb)?;
    if config.graphics.accel3d {
        let h = vms.host();
        if !config.graphics.render_node.is_empty() {
            if !Path::new(&config.graphics.render_node).exists() {
                return Err(Refusal(
                    "graphics-unavailable",
                    format!(
                        "render node {} is not available on this server",
                        config.graphics.render_node
                    ),
                ));
            }
        } else if !h.graphics.accel3d_available {
            return Err(Refusal(
                "graphics-unavailable",
                h.graphics
                    .problem
                    .unwrap_or_else(|| "3D acceleration is not available on this server".into()),
            ));
        }
        if config.graphics.vulkan && !h.graphics.venus_available {
            return Err(Refusal(
                "graphics-unavailable",
                h.graphics.venus_problem.unwrap_or_else(|| {
                    "Vulkan (Venus) 3D acceleration is not available on this server".into()
                }),
            ));
        }
    }
    if config.firmware != VmFirmware::Bios && !Path::new(&paths.nvram()).exists() {
        return Err(Refusal(
            "vm-damaged",
            format!("{} has lost its UEFI variables (nvram.fd)", config.name),
        ));
    }
    Ok(())
}

/// Right after a VM stopped, the server's driver may still be taking its drives back.
fn wait_for_drives(config: &VmConfig) {
    let back = |p: &VmPci| {
        p.serial.is_empty()
            || !host::pci_identity(Path::new("/"), &p.address)
                .serial
                .is_empty()
    };
    for _ in 0..20 {
        if config.pci.iter().all(back) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Starts a VM, holding its lock.
pub fn start(vms: &Vms, name: &str) -> Result<(), Refusal> {
    let lock = vms.guards.vm(name);
    let _held = hold(&lock);
    start_locked(vms, name, false)
}

pub(super) fn start_locked(vms: &Vms, name: &str, automatic: bool) -> Result<(), Refusal> {
    let (mut config, paths) = vms.find(name)?;
    wait_for_drives(&config);
    start_checks(vms, &config, &paths)?;
    super::disks::publish(&vms.storage, &config, || Ok(()))?;
    if media::verify(&mut config)? {
        vms.write_config(&paths, &config)?;
    }
    if config.tpm && !Path::new(&paths.tpm()).is_dir() {
        let tpm = paths.tpm();
        run(
            "vm-start-failed",
            "install",
            &["-d", "-m", "0700", "-o", "tss", "-g", "tss", &tpm],
        )?;
    }
    // Ensure mediated GPU instances (GVT-g / NVIDIA vGPU) exist in sysfs.
    let mut mdev_changed = false;
    for m in &mut config.mdev {
        if m.uuid.is_empty() {
            m.uuid = enzimos_server_vms::names::new_uuid();
            mdev_changed = true;
        }
        let instance = format!("/sys/bus/mdev/devices/{}", m.uuid);
        if !Path::new(&instance).exists() {
            let create = format!(
                "/sys/bus/pci/devices/{}/mdev_supported_types/{}/create",
                m.parent_address, m.type_name
            );
            std::fs::write(&create, format!("{}\n", m.uuid)).map_err(|e| {
                Refusal(
                    "vm-start-failed",
                    format!(
                        "cannot create mediated GPU {} ({}): {e}",
                        m.type_name, m.uuid
                    ),
                )
            })?;
        }
    }
    if mdev_changed {
        vms.write_config(&paths, &config)?;
    }
    if super::needs_forwarding(&config).0 {
        vms.ensure_nat()?;
    }
    vms.sync_forwarding(Some(&config));
    if config.memory.hugepages {
        guard::reserve_hugepages(name, config.memory.max_bytes)?;
    }
    let graphics = if config.pci.iter().any(has_igd) {
        take_graphics()
    } else {
        Ok(())
    };
    let started = graphics
        .and_then(|()| vms.define(&config, &paths))
        .and_then(|()| {
            if automatic {
                super::jobs::before_launch(vms, &config)
            } else {
                Ok(())
            }
        })
        .and_then(|()| virsh("vm-start-failed", &["start", name]).map(|_| ()));
    guard::start_finished(name);
    if started.is_err() {
        reconcile_after_stop(vms);
    } else {
        super::jobs::save_turn(&config, super::jobs::Turn::Started)?;
        super::release_autostart(name);
        let plugged = vms.usb_devices(&vms.configs());
        vms.usb_sessions.on_vm_start(name, &config.usb, &plugged);
    }
    started
}

/// Removes mediated GPU instances (GVT-g / NVIDIA vGPU) from sysfs if present.
pub fn remove_mdev_instances(root: &Path, uuids: &[String]) {
    for uuid in uuids {
        if !enzimos_server_vms::names::valid_uuid(uuid) {
            continue;
        }
        let remove = root.join(format!("sys/bus/mdev/devices/{uuid}/remove"));
        if remove.exists()
            && let Err(e) = std::fs::write(&remove, "1\n")
        {
            tracing::warn!(%uuid, %e, "could not remove mediated GPU instance");
        }
    }
}

/// After a VM stopped: give back its huge pages, its network exceptions,
/// clean up any mediated GPU instances of stopped VMs, and forget live USB.
pub fn reconcile_after_stop(vms: &Vms) {
    // Unknown is not "nothing runs": giving back a running VM's pages would take its memory away.
    guard::reconcile_hugepages(|| {
        let states = vms.try_states()?;
        let running: Vec<String> = states
            .iter()
            .filter(|(_, s)| {
                matches!(
                    s,
                    VmState::Running | VmState::Paused | VmState::ShuttingDown
                )
            })
            .map(|(n, _)| n.clone())
            .collect();
        vms.usb_sessions.prune_stopped(&running);
        let stopped_mdevs: Vec<String> = vms
            .configs()
            .into_iter()
            .filter(|(c, _)| !running.contains(&c.name))
            .flat_map(|(c, _)| c.mdev.into_iter().map(|m| m.uuid))
            .filter(|u| !u.is_empty())
            .collect();
        remove_mdev_instances(Path::new("/"), &stopped_mdevs);
        Some(running)
    });
    vms.sync_forwarding(None);
}

/// `vm-power`: `{name, action}`.
pub struct VmPower(pub Vms);

impl Provider for VmPower {
    fn name(&self) -> &'static str {
        "vm-power"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let action = param_str(params, "action")?;
        if !POWER.contains(&action) {
            return Err(Refusal(
                "request-invalid",
                format!("unknown action {action}"),
            ));
        }
        let (config, paths) = vms.find(name)?;
        let state = vms.state(name);
        let ok = match action {
            "cancel-start" => super::jobs::waiting(vms, &config).is_some(),
            "start" => guard::confirmed_stopped(name)?,
            "resume" => state == VmState::Paused,
            "pause" => state == VmState::Running,
            "force-off" => running(state),
            _ => matches!(state, VmState::Running | VmState::ShuttingDown),
        };
        if !ok {
            return Err(Refusal(
                "vm-state",
                format!("{name} is {state:?}; it cannot {action} now").to_lowercase(),
            ));
        }
        if action == "start" {
            wait_for_drives(&config);
            start_checks(vms, &config, &paths)?;
        }
        let mut warnings = Vec::new();
        if action == "force-off" || action == "reset" {
            warnings.push(
                "Like pulling the plug: the guest loses anything it has not saved.".to_owned(),
            );
        }
        Ok(
            json!({ "vm": { "name": name, "action": action, "uuid": config.uuid }, "warnings": warnings }),
        )
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let action = param_str(&plan["vm"], "action")?.to_owned();
            let (config, _) = vms.find(&name)?;
            if config.uuid != plan["vm"]["uuid"].as_str().unwrap_or_default() {
                return Err(Refusal(
                    "plan-stale",
                    format!("{name} was replaced since this plan"),
                ));
            }
            progress(&action);
            if action == "start" {
                super::jobs::forget_tries(&name);
                start(&vms, &name)?;
            } else {
                let lock = vms.guards.vm(&name);
                let _held = hold(&lock);
                if action == "cancel-start" {
                    if super::jobs::attempted(&config) || !guard::confirmed_stopped(&name)? {
                        return Err(Refusal("vm-state", "Already started".into()));
                    }
                    super::jobs::save_turn(&config, super::jobs::Turn::Off)?;
                    return Ok(json!({"name":name, "action":action}));
                }
                let command = match action.as_str() {
                    "shutdown" => "shutdown",
                    "force-off" => "destroy",
                    "reboot" => "reboot",
                    "reset" => "reset",
                    "pause" => "suspend",
                    "resume" => "resume",
                    _ => return Err(Refusal("plan-invalid", action)),
                };
                virsh("vm-power-failed", &[command, &name])?;
                if matches!(action.as_str(), "shutdown" | "force-off") {
                    super::jobs::save_turn(&config, super::jobs::Turn::Off)?;
                }
                if action == "force-off" {
                    reconcile_after_stop(&vms);
                }
            }
            Ok(json!({ "name": name, "action": action, "state": vms.state(&name) }))
        })
    }
}

fn dependent_clones(paths: &VmPaths) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if paths.kind != PoolKind::Zfs {
        return out;
    }
    let Some(text) = try_run(
        "zfs",
        &[
            "list",
            "-H",
            "-r",
            "-t",
            "snapshot",
            "-o",
            "name,clones",
            &paths.dataset(),
        ],
    ) else {
        return out;
    };
    for line in text.lines() {
        let mut f = line.split('\t');
        let (Some(snap), Some(clones)) = (f.next(), f.next()) else {
            continue;
        };
        if clones == "-" || clones.is_empty() {
            continue;
        }
        let id = snap
            .rsplit_once('@')
            .map(|(_, id)| id.to_owned())
            .unwrap_or_default();
        for clone in clones.split(',') {
            // tank/vms/OTHER or tank/vms/OTHER/disk0: report the VM.
            let vm = clone
                .strip_prefix(&format!("{}/vms/", paths.pool))
                .and_then(|r| r.split('/').next())
                .unwrap_or(clone)
                .to_owned();
            let list = out.entry(id.clone()).or_default();
            if !list.contains(&vm) {
                list.push(vm);
            }
        }
    }
    out
}

pub fn clones_of(paths: &VmPaths) -> Vec<String> {
    let mut all: Vec<String> = dependent_clones(paths).into_values().flatten().collect();
    all.sort();
    all.dedup();
    all
}

/// `vm-delete`: `{name}`.
pub struct VmDelete(pub Vms);

impl Provider for VmDelete {
    fn name(&self) -> &'static str {
        "vm-delete"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let (config, paths) = vms.find(name)?;
        guard::require_stopped(name)?;
        let clones = clones_of(&paths);
        if !clones.is_empty() {
            return Err(Refusal(
                "vm-has-clones",
                format!(
                    "{} {} made from {name}; delete {} first",
                    clones.join(", "),
                    if clones.len() == 1 { "was" } else { "were" },
                    if clones.len() == 1 { "it" } else { "them" }
                ),
            ));
        }
        let inventory = snapshot_inventory(&paths)?;
        let snapshots = snapshot_summary(paths.kind, &inventory);
        Ok(json!({
            "vm": { "name": name, "action": "delete", "uuid": config.uuid },
            "generation": guard::generation(&paths)?,
            "snapshotInventory": inventory,
            "erases": format!("{name}: its virtual disks, {snapshots}, UEFI variables and TPM"),
            "changes": summary(&config),
            "commands": paths.destroy(),
            "warnings": ["Physical disks given to it are not changed. Backups of this VM are kept; delete them separately."],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            let (config, paths) = same_vm(&vms, &plan)?;
            guard::require_stopped(&name)?;
            if !clones_of(&paths).is_empty() {
                return Err(Refusal(
                    "plan-stale",
                    format!("a VM was made from {name} since this plan"),
                ));
            }
            same_inventory(&plan["snapshotInventory"], snapshot_inventory(&paths))?;
            progress("deleting");
            let mdev_uuids: Vec<String> = config.mdev.iter().map(|m| m.uuid.clone()).collect();
            remove_mdev_instances(Path::new("/"), &mdev_uuids);
            if let Err(e) = virsh("vm-delete-failed", &["undefine", &name, "--keep-nvram"]) {
                // Only a domain libvirt does not know may stay undefined.
                if !guard::confirmed_stopped(&name)?
                    || try_run("virsh", &["-c", "qemu:///system", "-q", "dominfo", &name]).is_some()
                {
                    return Err(e);
                }
            }
            run_all("vm-delete-failed", &paths.destroy())?;
            super::disks::deleted(&vms.storage, &config);
            let _ = std::fs::remove_file(labels_file(&paths));
            let _ = std::fs::remove_file(guard::rollback_journal(&paths));
            super::jobs::forget_tries(&name);
            let apps = crate::apps::Apps::system(vms.storage.clone());
            crate::apps::backup::forget(&apps, &format!("vm:{name}"));
            Ok(json!({ "deleted": name }))
        })
    }
}

/// Every snapshot below a VM, its volumes' included; an error when they cannot all be listed.
pub fn snapshot_inventory(paths: &VmPaths) -> Result<Vec<String>, Refusal> {
    let unknown =
        |e: std::io::Error| Refusal("vm-state-unknown", format!("{}: {e}", paths.snapshot_dir()));
    let mut out: Vec<String> = match paths.kind {
        PoolKind::Zfs => run(
            "vm-state-unknown",
            "zfs",
            &[
                "list",
                "-H",
                "-r",
                "-t",
                "snapshot",
                "-o",
                "name",
                &paths.dataset(),
            ],
        )?
        .lines()
        .map(String::from)
        .collect(),
        PoolKind::Btrfs | PoolKind::Array => match std::fs::read_dir(paths.snapshot_dir()) {
            Ok(rd) => rd
                .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect::<Result<_, _>>()
                .map_err(unknown)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(unknown(e)),
        },
    };
    out.sort();
    Ok(out)
}

/// How a deletion names the snapshots it erases: from the checked inventory, one per snapshot (a
/// ZFS snapshot spans the VM's volumes), with those this server did not make called out.
fn snapshot_summary(kind: PoolKind, inventory: &[String]) -> String {
    // ZFS lists `DATASET@ID` per volume; btrfs lists each snapshot's whole
    // folder name, which may contain `@` itself.
    let mut ids: Vec<&str> = inventory
        .iter()
        .map(|s| match kind {
            PoolKind::Zfs => s.rsplit_once('@').map_or(s.as_str(), |(_, id)| id),
            PoolKind::Btrfs | PoolKind::Array => s.as_str(),
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let foreign = ids
        .iter()
        .filter(|id| {
            enzimos_server_vms::names::parse_snapshot_id(id).is_none()
                && !enzimos_server_vms::names::for_backup(id)
        })
        .count();
    let all = match ids.len() {
        1 => "1 snapshot".to_owned(),
        n => format!("{n} snapshots"),
    };
    match foreign {
        0 => all,
        n => format!("{all} ({n} not made by this server)"),
    }
}

fn same_inventory(planned: &Value, now: Result<Vec<String>, Refusal>) -> Result<(), Refusal> {
    let planned: Vec<String> = serde_json::from_value(planned.clone())
        .map_err(|_| Refusal("plan-invalid", "the plan lists no snapshots".into()))?;
    if planned != now? {
        return Err(Refusal(
            "plan-stale",
            "snapshots were taken or removed since this plan; review the deletion again".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Label {
    pub label: String,
    pub while_running: bool,
}

/// Snapshot labels, kept beside the VMs' datasets: `vms/.snapshots/NAME.json`.
pub fn labels_file(paths: &VmPaths) -> String {
    format!("{}/.snapshots/{}.json", paths.parent_dir(), paths.name)
}

pub fn labels(paths: &VmPaths) -> BTreeMap<String, Label> {
    std::fs::read(labels_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn set_label(paths: &VmPaths, id: &str, label: Option<Label>) -> Result<(), Refusal> {
    let mut all = labels(paths);
    match label {
        Some(l) => {
            all.insert(id.to_owned(), l);
        }
        None => {
            all.remove(id);
        }
    }
    let file = labels_file(paths);
    if let Some(dir) = Path::new(&file).parent() {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    }
    super::write_private(
        &file,
        &serde_json::to_vec_pretty(&all).expect("labels serialize"),
    )
}

/// Takes a snapshot, freezing the guest's file systems first when its agent
/// answers and making sure they thaw. Returns whether the VM was running.
pub fn take_snapshot(name: &str, paths: &VmPaths, id: &str, label: &str) -> Result<bool, Refusal> {
    guard::require_rolled_back(paths)?;
    // An earlier freeze still waiting for its thaw is settled first; a new
    // one would otherwise end with clearing its record.
    guard::settle_pending_thaw(
        guard::maybe_frozen(name),
        || guard::agent_call("domfsthaw", name) || guard::confirmed_stopped(name).unwrap_or(false),
        || guard::clear_frozen(name),
    )?;
    let was_running = !guard::confirmed_stopped(name).unwrap_or(false);
    let ((), frozen) = guard::with_frozen(
        || {
            if was_running {
                guard::mark_frozen(name)
            } else {
                Ok(())
            }
        },
        || {
            if was_running {
                guard::agent_freeze(name)
            } else {
                guard::Freeze::NotFrozen
            }
        },
        || run_all("vm-snapshot-failed", &paths.snapshot_create(id)),
        || guard::agent_call("domfsthaw", name),
        std::time::Duration::from_secs(2),
        || guard::clear_frozen(name),
    )?;
    set_label(
        paths,
        id,
        Some(Label {
            label: label.to_owned(),
            while_running: was_running && !frozen,
        }),
    )?;
    Ok(was_running)
}

pub fn new_snapshot_id(paths: &VmPaths) -> String {
    let existing: Vec<String> = super::queries::snapshots(paths)
        .into_iter()
        .map(|s| s.id)
        .collect();
    let mut t = super::now();
    loop {
        let id = snapshot_id(t);
        if !existing.contains(&id) && !Path::new(&paths.snapshot_path(&id)).exists() {
            return id;
        }
        t += 1;
    }
}

/// `vm-snapshot`: `{name, label}`.
pub struct VmSnapshot(pub Vms);

impl Provider for VmSnapshot {
    fn name(&self) -> &'static str {
        "vm-snapshot"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let label = params["label"].as_str().unwrap_or("").trim().to_owned();
        if !valid_label(&label) {
            return Err(Refusal(
                "request-invalid",
                "a label is at most 64 characters".into(),
            ));
        }
        let (config, paths) = vms.find(name)?;
        let id = new_snapshot_id(&paths);
        let mut warnings = Vec::new();
        if config
            .disks
            .iter()
            .any(|disk| matches!(disk.source, VmDiskSource::Physical { .. }))
        {
            warnings.push("Physical disks are excluded. Going back to this snapshot will not restore their contents.".to_owned());
        }
        if !guard::confirmed_stopped(name).unwrap_or(false) {
            warnings.push("The VM is running: the snapshot is like a sudden power cut, unless the QEMU guest agent can pause its file systems for a moment.".to_owned());
        }
        Ok(json!({
            "vm": { "name": name, "action": "snapshot", "uuid": config.uuid },
            "snapshot": id,
            "label": label,
            "commands": paths.snapshot_create(&id),
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let id = param_str(&plan, "snapshot")?.to_owned();
            let label = plan["label"].as_str().unwrap_or("").to_owned();
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            let (config, paths) = vms.find(&name)?;
            if config.uuid != plan["vm"]["uuid"].as_str().unwrap_or_default() {
                return Err(Refusal(
                    "plan-stale",
                    format!("{name} was replaced since this plan"),
                ));
            }
            progress("snapshotting");
            take_snapshot(&name, &paths, &id, &label)?;
            Ok(json!({ "snapshot": id }))
        })
    }
}

/// What a roll back to a ZFS snapshot does with each volume: those in the
/// snapshot's configuration go back (each must have the snapshot), those
/// added since are removed. Anything ambiguous refuses the roll back.
pub fn rollback_volumes(
    in_snapshot_config: &[String],
    current: &[String],
    with_snapshot: &[String],
) -> Result<(Vec<String>, Vec<String>), Refusal> {
    for v in in_snapshot_config {
        if !current.contains(v) || !with_snapshot.contains(v) {
            return Err(Refusal(
                "snapshot-incomplete",
                format!(
                    "{v} has no copy in this snapshot, so the VM cannot be returned to it as a whole"
                ),
            ));
        }
    }
    let mut back = Vec::new();
    let mut remove = Vec::new();
    for v in current {
        if in_snapshot_config.contains(v) {
            back.push(v.clone());
        } else if with_snapshot.contains(v) {
            return Err(Refusal(
                "snapshot-incomplete",
                format!("{v} is in the snapshot but not in its configuration"),
            ));
        } else {
            remove.push(v.clone());
        }
    }
    Ok((back, remove))
}

/// The inventory a ZFS roll back depends on, read completely or not at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub snapshots: Vec<String>,
    pub volumes: Vec<String>,
    pub with_snapshot: Vec<String>,
}

fn zfs_inventory(paths: &VmPaths, id: &str) -> Result<Inventory, Refusal> {
    let list = |kind: &str, depth: &str, target: &str| -> Result<Vec<String>, Refusal> {
        Ok(run(
            "vm-state-unknown",
            "zfs",
            &[
                "list", "-H", "-r", "-d", depth, "-t", kind, "-o", "name", target,
            ],
        )?
        .lines()
        .map(String::from)
        .collect())
    };
    let prefix = format!("{}/", paths.dataset());
    let snapshots: Vec<String> = list("snapshot", "1", &paths.dataset())?
        .into_iter()
        .filter_map(|s| {
            s.strip_prefix(&format!("{}@", paths.dataset()))
                .map(String::from)
        })
        .collect();
    let volumes: Vec<String> = list("volume", "1", &paths.dataset())?
        .into_iter()
        .filter_map(|v| v.strip_prefix(&prefix).map(String::from))
        .collect();
    let mut with_snapshot = Vec::new();
    for v in &volumes {
        let snaps = list("snapshot", "1", &paths.volume_dataset(v))?;
        if snaps.iter().any(|s| s.ends_with(&format!("@{id}"))) {
            with_snapshot.push(v.clone());
        }
    }
    Ok(Inventory {
        snapshots,
        volumes,
        with_snapshot,
    })
}

fn snapshot_config_volumes(paths: &VmPaths, id: &str) -> Result<Vec<String>, Refusal> {
    let file = format!("{}/{}", paths.snapshot_path(id), layout::CONFIG_FILE);
    let bytes =
        std::fs::read(&file).map_err(|e| Refusal("snapshot-incomplete", format!("{file}: {e}")))?;
    let c: VmConfig = serde_json::from_slice(&bytes)
        .map_err(|e| Refusal("snapshot-incomplete", e.to_string()))?;
    enzimos_server_vms::backup::check_config_shape(&c).map_err(refusal)?;
    Ok(c.disks
        .iter()
        .filter(|d| matches!(d.source, VmDiskSource::Volume { .. }))
        .map(|d| d.id.clone())
        .collect())
}

/// `vm-snapshot-rollback`: `{name, snapshot}`.
pub struct VmSnapshotRollback(pub Vms);

impl Provider for VmSnapshotRollback {
    fn name(&self) -> &'static str {
        "vm-snapshot-rollback"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let id = param_str(params, "snapshot")?;
        let (config, paths) = vms.find(name)?;
        guard::require_stopped(name)?;
        check_rollback(&config, &snapshot_raw_config(&paths, id)?)?;
        let all = super::queries::snapshots(&paths);
        let snap = all
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| Refusal("not-found", format!("{name} has no snapshot {id}")))?;
        let later: Vec<String> = all
            .iter()
            .filter(|s| s.created_at > snap.created_at)
            .map(|s| s.id.clone())
            .collect();
        let mut erased = Vec::new();
        let (commands, inventory) = match paths.kind {
            PoolKind::Zfs => {
                if let Some((sid, users)) = dependent_clones(&paths)
                    .iter()
                    .find(|(s, _)| later.contains(s))
                {
                    return Err(Refusal(
                        "vm-has-clones",
                        format!(
                            "{} {} made from the later snapshot {sid}; going back would remove it",
                            users.join(", "),
                            if users.len() == 1 { "was" } else { "were" }
                        ),
                    ));
                }
                let inventory = zfs_inventory(&paths, id)?;
                let (back, remove) = rollback_volumes(
                    &snapshot_config_volumes(&paths, id)?,
                    &inventory.volumes,
                    &inventory.with_snapshot,
                )?;
                let mut commands = paths.snapshot_rollback(id, &back);
                for disk in &remove {
                    commands.push(vec![
                        "zfs".into(),
                        "destroy".into(),
                        "-r".into(),
                        paths.volume_dataset(disk),
                    ]);
                    erased.push(format!("{disk} (added after the snapshot)"));
                }
                erased.extend(later.iter().map(|s| format!("the later snapshot {s}")));
                (commands, Some(inventory))
            }
            PoolKind::Btrfs | PoolKind::Array => (paths.snapshot_rollback(id, &[]), None),
        };
        let mut plan = json!({
            "vm": { "name": name, "action": "rollback", "uuid": config.uuid },
            "generation": guard::generation(&paths)?,
            "snapshot": id,
            "inventory": inventory,
            "changes": [format!("Return {name} to {}{}", id, if snap.label.is_empty() { String::new() } else { format!(" (“{}”)", snap.label) })],
            "commands": commands,
            "warnings": ["Everything the VM wrote since the snapshot is lost. Its processors, memory, firmware and virtual disks return to the snapshot. Its autostart, USB and PCI devices, physical disks, shared folders, networks, drive media and backup schedule stay as they are now."],
        });
        if !erased.is_empty() {
            plan["erases"] = json!(erased.join(", "));
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let id = param_str(&plan, "snapshot")?.to_owned();
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            let (current, paths) = same_vm(&vms, &plan)?;
            guard::require_stopped(&name)?;
            check_rollback(&current, &snapshot_raw_config(&paths, &id)?)?;
            if paths.kind == PoolKind::Zfs {
                let planned: Inventory = from_plan(&plan, "inventory")?;
                if zfs_inventory(&paths, &id)? != planned {
                    return Err(Refusal(
                        "plan-stale",
                        format!(
                            "{name}'s volumes or snapshots changed since this plan; plan again"
                        ),
                    ));
                }
            }
            progress("restoring");
            restore_storage(&vms, &current, &paths, &id, &from_plan(&plan, "commands")?)?;
            let kept: Vec<String> = super::queries::snapshots(&paths)
                .into_iter()
                .map(|s| s.id)
                .collect();
            let mut all = labels(&paths);
            all.retain(|sid, _| kept.contains(sid));
            let _ = super::write_private(
                &labels_file(&paths),
                &serde_json::to_vec_pretty(&all).expect("labels"),
            );
            let (config, paths) = vms.find(&name)?;
            vms.define(&config, &paths)?;
            Ok(json!({ "name": name }))
        })
    }
}

fn restore_storage(
    vms: &Vms,
    current: &VmConfig,
    paths: &VmPaths,
    id: &str,
    commands: &Commands,
) -> Result<(), Refusal> {
    let journal = guard::rollback_journal(paths);
    let prepare = |target: &VmPaths, host_side: &VmConfig| {
        trust::adopt(Path::new(&target.dir()), trust::tss_ids()?)
            .map_err(|e| Refusal("vm-rollback-failed", e))?;
        let restored =
            trust::read_config_unbound(target).map_err(|e| Refusal("vm-rollback-failed", e))?;
        check_rollback(host_side, &restored)?;
        vms.write_config(target, &keep_host_side(&restored, host_side))?;
        seal(target)
    };
    if paths.kind == PoolKind::Zfs {
        let host_side = begin_rollback(&journal, current)?;
        run_all("vm-rollback-failed", commands)?;
        prepare(paths, &host_side)?;
    } else {
        let [snapshot, exchange, delete] = commands.as_slice() else {
            return Err(Refusal("plan-stale", "Plan the rollback again".into()));
        };
        if *commands != paths.snapshot_rollback(id, &[]) {
            return Err(Refusal("plan-stale", "Plan the rollback again".into()));
        }
        // Both sides of the exchange must be ready to start, even after a power cut.
        let stage = paths.rollback_stage();
        let discard = || run_command("vm-rollback-failed", delete);
        if Path::new(&stage.dir())
            .try_exists()
            .map_err(|e| Refusal("vm-rollback-failed", e.to_string()))?
        {
            discard()?;
        }
        run_command("vm-rollback-failed", snapshot)?;
        let switched =
            prepare(&stage, current).and_then(|()| run_command("vm-rollback-failed", exchange));
        let cleanup = discard();
        switched?;
        cleanup?;
    }
    let fail = |e: std::io::Error| {
        Refusal(
            "vm-rollback-failed",
            format!("Could not clear the rollback journal: {e}"),
        )
    };
    match std::fs::remove_file(&journal) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && paths.kind != PoolKind::Zfs => Ok(()),
        Err(e) => Err(fail(e)),
        Ok(()) => std::fs::File::open(Path::new(&journal).parent().expect("journal directory"))
            .and_then(|d| d.sync_all())
            .map_err(fail),
    }
}

/// The configuration stored in a snapshot, checked for shape only: it may
/// name the pool or the VM as they were then.
fn snapshot_raw_config(paths: &VmPaths, id: &str) -> Result<VmConfig, Refusal> {
    let file = format!("{}/{}", paths.snapshot_path(id), layout::CONFIG_FILE);
    let bytes =
        std::fs::read(&file).map_err(|e| Refusal("snapshot-incomplete", format!("{file}: {e}")))?;
    let c: VmConfig = serde_json::from_slice(&bytes)
        .map_err(|e| Refusal("snapshot-incomplete", e.to_string()))?;
    enzimos_server_vms::backup::check_config_shape(&c).map_err(refusal)?;
    Ok(c)
}

/// A snapshot is rolled back to only when it is of this very VM, whatever
/// its pool was called then.
fn check_rollback(current: &VmConfig, snapshot: &VmConfig) -> Result<(), Refusal> {
    if snapshot.uuid != current.uuid {
        return Err(Refusal(
            "snapshot-foreign",
            format!(
                "this snapshot holds another VM ({}); {} cannot return to it",
                snapshot.name, current.name
            ),
        ));
    }
    for disk in &current.disks {
        if matches!(disk.source, VmDiskSource::Physical { .. })
            && snapshot
                .disks
                .iter()
                .any(|v| v.id == disk.id && matches!(v.source, VmDiskSource::Volume { .. }))
        {
            return Err(Refusal(
                "vm-disk-conflict",
                format!(
                    "A physical disk occupies {}. Move it to another slot before restoring this snapshot.",
                    disk.id
                ),
            ));
        }
    }
    Ok(())
}

/// What a rollback journal holds: whose it is, and the host-side settings
/// the VM had before the rollback began.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RollbackJournal {
    server: String,
    name: String,
    uuid: String,
    host_side: VmConfig,
}

/// The host-side settings of a rollback in progress, from its journal: only
/// a journal this server wrote for this VM counts.
pub fn pending_host_side(journal: &str, name: &str) -> Option<VmConfig> {
    read_journal(journal, name).ok().flatten()
}

fn read_journal(journal: &str, name: &str) -> std::io::Result<Option<VmConfig>> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(journal)
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes)?;
    let j: RollbackJournal = serde_json::from_slice(&bytes)?;
    Ok((j.server == trust::machine_id()
        && j.name == name
        && j.host_side.name == name
        && j.host_side.uuid == j.uuid)
        .then_some(j.host_side))
}

/// Starts a rollback: writes the journal with `current`, or, when an earlier
/// attempt left one, keeps it and returns its settings.
fn begin_rollback(journal: &str, current: &VmConfig) -> Result<VmConfig, Refusal> {
    if let Some(earlier) = read_journal(journal, &current.name)
        .map_err(|e| Refusal("vm-rollback-failed", e.to_string()))?
    {
        return Ok(earlier);
    }
    let record = RollbackJournal {
        server: trust::machine_id(),
        name: current.name.clone(),
        uuid: current.uuid.clone(),
        host_side: current.clone(),
    };
    super::write_private(journal, &serde_json::to_vec(&record).expect("journal"))?;
    Ok(current.clone())
}

/// After a roll back: the snapshot's machine with this server's current host-side choices. A
/// snapshot can predate an import or a change of permissions, so what reaches the host
/// (autostart, USB, PCI, physical disks, shared folders, networks, drive media, backups) is never
/// taken from it.
pub fn keep_host_side(restored: &VmConfig, current: &VmConfig) -> VmConfig {
    let mut c = restored.clone();
    c.name = current.name.clone();
    c.pool = current.pool.clone();
    c.uuid = current.uuid.clone();
    c.autostart = current.autostart.clone();
    c.usb = current.usb.clone();
    c.pci = current.pci.clone();
    c.shared_folders = current.shared_folders.clone();
    c.networks = current.networks.clone();
    c.cdroms = current.cdroms.clone();
    c.backup_schedule = current.backup_schedule.clone();
    c.console_loss_accepted = current.console_loss_accepted;
    c.disks
        .retain(|d| matches!(d.source, VmDiskSource::Volume { .. }));
    let physical: Vec<_> = current
        .disks
        .iter()
        .filter(|d| !matches!(d.source, VmDiskSource::Volume { .. }))
        .cloned()
        .collect();
    c.disks.extend(physical);
    c
}

/// `vm-snapshot-delete`: `{name, snapshot}`.
pub struct VmSnapshotDelete(pub Vms);

impl Provider for VmSnapshotDelete {
    fn name(&self) -> &'static str {
        "vm-snapshot-delete"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let id = param_str(params, "snapshot")?;
        let (config, paths) = vms.find(name)?;
        if !super::queries::snapshots(&paths).iter().any(|s| s.id == id) {
            return Err(Refusal("not-found", format!("{name} has no snapshot {id}")));
        }
        if let Some(clones) = dependent_clones(&paths).get(id) {
            return Err(Refusal(
                "vm-has-clones",
                format!(
                    "{} {} made from this snapshot",
                    clones.join(", "),
                    if clones.len() == 1 { "was" } else { "were" }
                ),
            ));
        }
        Ok(json!({
            "vm": { "name": name, "action": "snapshot-delete", "uuid": config.uuid },
            "snapshot": id,
            "erases": format!("the snapshot {id}"),
            "commands": paths.snapshot_delete(id),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let id = param_str(&plan, "snapshot")?.to_owned();
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            let (config, paths) = vms.find(&name)?;
            if config.uuid != plan["vm"]["uuid"].as_str().unwrap_or_default() {
                return Err(Refusal(
                    "plan-stale",
                    format!("{name} was replaced since this plan"),
                ));
            }
            if dependent_clones(&paths).contains_key(&id) {
                return Err(Refusal(
                    "vm-has-clones",
                    "a VM was made from this snapshot since the plan".into(),
                ));
            }
            progress("deleting");
            run_all("vm-snapshot-failed", &paths.snapshot_delete(&id))?;
            set_label(&paths, &id, None)?;
            Ok(json!({ "deleted": id }))
        })
    }
}

/// A copy's configuration: a new identity, no devices of the original, and
/// (see the run) a new TPM and new UEFI variables. Copies, templates and
/// VMs made from templates never share the original's TPM keys, its
/// enrolled firmware state, its physical disks or its USB and PCI devices.
pub fn clone_config(
    source: &VmConfig,
    new_name: &str,
    template: bool,
    now: i64,
    uuid: String,
) -> VmConfig {
    let mut config = source.clone();
    config.name = new_name.to_owned();
    config.uuid = uuid;
    config.template = template;
    config.autostart.enabled = false;
    config.backup_schedule = None;
    config.created_at = now;
    config
        .disks
        .retain(|d| matches!(d.source, VmDiskSource::Volume { .. }));
    config.pci.clear();
    config.mdev.clear();
    config.usb.clear();
    config.console_loss_accepted = false;
    for nic in &mut config.networks {
        nic.mac.clear();
    }
    config
}

/// `vm-clone`: `{name, newName, template}`.
pub struct VmClone(pub Vms);

impl Provider for VmClone {
    fn name(&self) -> &'static str {
        "vm-clone"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let new_name = param_str(params, "newName")?;
        let template = params["template"] == true;
        let (source, paths) = vms.find(name)?;
        name_free(vms, new_name, &source.pool, false)?;
        let target = VmPaths::new(paths.kind, &paths.pool, new_name);
        let id = new_snapshot_id(&paths);
        let volumes: Vec<String> = source
            .disks
            .iter()
            .filter(|d| matches!(d.source, VmDiskSource::Volume { .. }))
            .map(|d| d.id.clone())
            .collect();
        let mut config = clone_config(&source, new_name, template, super::now(), new_uuid());
        let taken: Vec<String> = taken_macs(vms, new_name)
            .into_iter()
            .chain(source.networks.iter().map(|n| n.mac.clone()))
            .collect();
        fill_macs(&mut config, taken);
        let mut warnings = Vec::new();
        if !guard::confirmed_stopped(name).unwrap_or(false) {
            warnings.push(format!(
                "{name} is running: the copy is taken as if its power were cut."
            ));
        }
        if source
            .disks
            .iter()
            .any(|d| matches!(d.source, VmDiskSource::Physical { .. }))
            || !source.pci.is_empty()
            || !source.usb.is_empty()
        {
            warnings.push(
                "Physical disks and passthrough and USB devices stay with the original.".to_owned(),
            );
        }
        if source.tpm || source.firmware != VmFirmware::Bios {
            warnings.push("The copy gets its own new TPM and new UEFI settings. A guest that sealed secrets to its TPM (BitLocker) asks for its recovery key once.".to_owned());
        }
        if paths.kind == PoolKind::Zfs {
            warnings.push(format!(
                "The copy shares unchanged data with {name}'s snapshot {id}, so it takes almost no space at first; that snapshot and {name} stay until the copy is deleted."
            ));
        }
        let mut commands = paths.snapshot_create(&id);
        commands.extend(paths.clone_to(&target, &id, &volumes));
        commands.push(vec![
            "rm".into(),
            "-rf".into(),
            "--one-file-system".into(),
            "--".into(),
            target.tpm(),
        ]);
        commands.extend(firmware_commands(&config, &target));
        let action = if template {
            "template"
        } else if source.template {
            "from-template"
        } else {
            "clone"
        };
        Ok(json!({
            "vm": { "name": name, "action": action, "newName": new_name, "uuid": source.uuid },
            "generation": guard::generation(&paths)?,
            "snapshot": id,
            "volumes": volumes,
            "config": config,
            "changes": [match action {
                "template" => format!("Make the template {new_name} from {name}"),
                "from-template" => format!("Create the VM {new_name} from the template {name}"),
                _ => format!("Copy {name} to {new_name}"),
            }],
            "commands": commands,
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let id = param_str(&plan, "snapshot")?.to_owned();
            let volumes: Vec<String> = from_plan(&plan, "volumes")?;
            let config: VmConfig = from_plan(&plan, "config")?;
            let _reserved = vms.guards.reserve(&config.name)?;
            name_free(&vms, &config.name, &config.pool, true)
                .map_err(|e| Refusal("plan-stale", e.1))?;
            let snapshot = {
                // The source is locked from the identity check through the
                // snapshot, so the copy is of the reviewed configuration.
                let lock = vms.guards.vm(&name);
                let _held = hold(&lock);
                let (_, paths) = same_vm(&vms, &plan)?;
                progress("snapshotting");
                take_snapshot(&name, &paths, &id, &format!("Copied to {}", config.name))?;
                paths
            };
            progress("copying");
            build_staged(&vms, &config, |stage| {
                run_all("vm-clone-failed", &snapshot.clone_to(stage, &id, &volumes))?;
                // A copy never keeps the original's TPM keys.
                match std::fs::remove_dir_all(stage.tpm()) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(Refusal(
                            "vm-clone-failed",
                            format!("the copied TPM state could not be removed: {e}"),
                        ));
                    }
                    _ => {}
                }
                fresh_firmware(&config, stage)
            })?;
            Ok(json!({ "name": config.name }))
        })
    }
}

/// Makes a pool's `vm-backups` root trusted, creating it when missing.
pub fn ensure_backups_root(vms: &Vms, pool: &str) -> Result<(), Refusal> {
    let kind = vms.pool_kind(pool)?;
    vms.storage.require_open(pool)?;
    trust::ensure_named(pool, trust::BACKUPS, || match kind {
        PoolKind::Zfs => run(
            "vm-backup-failed",
            "zfs",
            &[
                "create",
                "-o",
                "compression=off",
                &layout::backups_dataset(pool),
            ],
        )
        .map(|_| ()),
        PoolKind::Btrfs | PoolKind::Array => run(
            "vm-backup-failed",
            "btrfs",
            &["subvolume", "create", &layout::backups_dir(pool)],
        )
        .map(|_| ()),
    })
}

/// A backup id that names a managed, mounted pool whose backups root this
/// server created, with every directory on the way to it trusted.
pub fn resolve_backup(vms: &Vms, id: &str) -> Result<(String, String, String, String), Refusal> {
    let (pool, vm, stamp) = layout::parse_backup_id(id)
        .ok_or_else(|| Refusal("request-invalid", "not a backup id".into()))?;
    vms.pool_kind(pool)?;
    vms.storage.require_open(pool)?;
    if let trust::Root::Foreign(why) = trust::named_state(pool, trust::BACKUPS) {
        return Err(Refusal(
            "backup-damaged",
            format!("{pool}/vm-backups cannot be trusted: {why}"),
        ));
    }
    let dir = layout::backup_dir(pool, vm, stamp);
    if let Some(why) = trust::chain_untrusted_dir(pool, Path::new(&dir)) {
        return Err(Refusal("not-found", format!("{id}: {why}")));
    }
    Ok((pool.to_owned(), vm.to_owned(), stamp.to_owned(), dir))
}

/// `vm-backup`: `{name, pool}`. Queues the backup and completes at once.
pub struct VmBackupNow(pub Vms);

impl Provider for VmBackupNow {
    fn name(&self) -> &'static str {
        "vm-backup"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let pool = param_str(params, "pool")?;
        let (mut config, paths) = vms.find(name)?;
        guard::require_rolled_back(&paths)?;
        match_sizes(&mut config, &paths)?;
        vms.pool_kind(pool)?;
        vms.storage.require_open(pool)?;
        if let trust::Root::Foreign(why) = trust::named_state(pool, trust::BACKUPS) {
            return Err(Refusal(
                "vm-root-untrusted",
                format!("{pool}/vm-backups cannot be used: {why}"),
            ));
        }
        let mut warnings = Vec::new();
        if config
            .disks
            .iter()
            .any(|d| matches!(d.source, VmDiskSource::Physical { .. }))
        {
            warnings.push("Physical disks are not backed up.".to_owned());
        }
        if pool == config.pool {
            warnings.push(
                "This backup is on the VM's own pool; it does not survive losing that pool."
                    .to_owned(),
            );
        }
        let used: u64 = super::queries::disk_usage(&config, &paths)
            .iter()
            .map(|u| u.used_bytes)
            .sum();
        Ok(json!({
            "vm": { "name": name, "action": "backup", "pool": pool, "uuid": config.uuid },
            "changes": [format!("Copy {name} ({} in use) to {}", gib(used), layout::backups_dataset(pool))],
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let pool = param_str(&plan["vm"], "pool")?.to_owned();
            let (config, _) = vms.find(&name)?;
            if config.uuid != plan["vm"]["uuid"].as_str().unwrap_or_default() {
                return Err(Refusal(
                    "plan-stale",
                    format!("{name} was replaced since this plan"),
                ));
            }
            ensure_backups_root(&vms, &pool)?;
            let job = vms.jobs.queue_backup(&name, &pool, false);
            Ok(json!({ "job": job }))
        })
    }
}

/// `vm-backup-restore`: `{backup, name, pool}`.
pub struct VmBackupRestore(pub Vms);

impl Provider for VmBackupRestore {
    fn name(&self) -> &'static str {
        "vm-backup-restore"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let id = param_str(params, "backup")?;
        let name = param_str(params, "name")?;
        let pool = param_str(params, "pool")?;
        let (_, vm, stamp, dir) = resolve_backup(vms, id)?;
        let manifest = super::jobs::checked_manifest(&dir, &vm)?;
        name_free(vms, name, pool, false)?;
        vms.pool_kind(pool)?;
        vms.storage.require_open(pool)?;
        let size: u64 = manifest
            .config
            .disks
            .iter()
            .map(|d| match d.source {
                VmDiskSource::Volume { size_bytes, .. } => size_bytes,
                _ => 0,
            })
            .sum();
        let mut warnings = if name == vm {
            vec!["This restores the same VM, with its TPM and UEFI variables. Restore it under its own name only while the original is gone. Its USB devices are chosen again.".to_owned()]
        } else {
            vec!["The restored VM is a new VM: new network addresses (MACs), new UEFI variables and an empty TPM, and its passthrough and USB devices are chosen again. Anything the guest sealed to the original's TPM, such as BitLocker, needs its recovery key.".to_owned()]
        };
        if super::jobs::short_image(&dir, &manifest.config)? {
            warnings.push("A disk was saved shorter than its configured size. The missing end of that disk cannot be restored.".into());
        }
        Ok(json!({
            "vm": { "name": name, "action": "restore", "pool": pool, "backup": id },
            "changes": [format!("Create {name} on {pool} from the backup of {vm} taken {stamp}"), format!("{} of virtual disks", gib(size))],
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let v = &plan["vm"];
            let name = param_str(v, "name")?;
            let pool = param_str(v, "pool")?;
            name_free(&vms, name, pool, false).map_err(|e| Refusal("plan-stale", e.1))?;
            let job = vms.jobs.queue_restore(param_str(v, "backup")?, name, pool);
            Ok(json!({ "job": job }))
        })
    }
}

/// `vm-backup-delete`: `{backup}`.
pub struct VmBackupDelete(pub Vms);

impl Provider for VmBackupDelete {
    fn name(&self) -> &'static str {
        "vm-backup-delete"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "backup")?;
        let (_, vm, stamp, dir) = resolve_backup(&self.0, id)?;
        Ok(json!({
            "vm": { "name": vm, "action": "backup-delete", "backup": id },
            "erases": format!("the backup of {vm} taken {stamp}"),
            "commands": [["rm", "-rf", "--one-file-system", "--", dir]],
        }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let id = param_str(&plan["vm"], "backup")?;
            let (_, _, _, dir) = resolve_backup(&vms, id)?;
            run(
                "command-failed",
                "rm",
                &["-rf", "--one-file-system", "--", &dir],
            )?;
            Ok(json!({ "deleted": id }))
        })
    }
}

const API_USER: &str = "enzimos-server";

/// `vm-library-setup`: `{pool}`.
pub struct VmLibrarySetup(pub Vms);

impl Provider for VmLibrarySetup {
    fn name(&self) -> &'static str {
        "vm-library-setup"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let pool = param_str(params, "pool")?;
        if Path::new(LIBRARY_PATH).join(LIBRARY_MARKER).exists() {
            return Err(Refusal("already-set-up", "the ISO library exists".into()));
        }
        let kind = vms.pool_kind(pool)?;
        vms.storage.require_open(pool)?;
        let dataset = format!("{pool}/vm-library");
        let commands: Commands = match kind {
            PoolKind::Zfs => vec![vec![
                "zfs".into(),
                "create".into(),
                "-o".into(),
                format!("mountpoint={LIBRARY_PATH}"),
                dataset.clone(),
            ]],
            PoolKind::Btrfs | PoolKind::Array => vec![
                vec![
                    "btrfs".into(),
                    "subvolume".into(),
                    "create".into(),
                    format!("{}/{dataset}", layout::POOL_ROOT),
                ],
                vec![
                    "systemctl".into(),
                    "enable".into(),
                    "--now".into(),
                    "srv-vm\\x2dlibrary.mount".into(),
                ],
            ],
        };
        Ok(json!({
            "vm": { "name": "", "action": "library-setup", "pool": pool },
            "pool": pool,
            "dataset": dataset,
            "path": LIBRARY_PATH,
            "kind": kind,
            "commands": commands,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let pool = param_str(&plan, "pool")?.to_owned();
            let dataset = format!("{pool}/vm-library");
            if Path::new(LIBRARY_PATH).join(LIBRARY_MARKER).exists() {
                return Err(Refusal("plan-stale", "the ISO library exists now".into()));
            }
            vms.storage.require_open(&pool)?;
            progress("creating");
            std::fs::create_dir_all(LIBRARY_PATH)
                .map_err(|e| Refusal("command-failed", e.to_string()))?;
            if vms.pool_kind(&pool)? == PoolKind::Btrfs {
                let source = format!("{}/{dataset}", layout::POOL_ROOT);
                run("command-failed", "btrfs", &["subvolume", "create", &source])?;
                super::on_pool::bind_library(&pool)?;
            } else {
                run(
                    "command-failed",
                    "zfs",
                    &[
                        "create",
                        "-o",
                        &format!("mountpoint={LIBRARY_PATH}"),
                        &dataset,
                    ],
                )?;
            }
            let user = nix::unistd::User::from_name(API_USER)
                .ok()
                .flatten()
                .ok_or_else(|| Refusal("user-not-found", API_USER.into()))?;
            let fail = |e: std::io::Error| Refusal("command-failed", e.to_string());
            let marker = Path::new(LIBRARY_PATH).join(LIBRARY_MARKER);
            std::fs::write(&marker, dataset.as_bytes()).map_err(fail)?;
            std::os::unix::fs::chown(&marker, Some(user.uid.as_raw()), Some(user.gid.as_raw()))
                .map_err(fail)?;
            // The library itself goes to the account last: from then on it
            // could put links in the way of the other names.
            for sub in ["vbios", ".transfers", ".meta", ""] {
                let dir = Path::new(LIBRARY_PATH).join(sub);
                std::fs::create_dir_all(&dir).map_err(fail)?;
                let group = if sub.is_empty() {
                    trust::vm_group()?
                } else {
                    user.gid.as_raw()
                };
                std::os::unix::fs::chown(&dir, Some(user.uid.as_raw()), Some(group))
                    .map_err(fail)?;
                use std::os::unix::fs::PermissionsExt;
                let mode = if sub.is_empty() {
                    0o710
                } else if sub.starts_with('.') {
                    0o700
                } else {
                    0o755
                };
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
                    .map_err(fail)?;
            }
            vms.storage.update_durable(|s| {
                if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool)
                    && !p.datasets.contains(&dataset)
                {
                    p.datasets.push(dataset.clone());
                }
                Ok(())
            })?;
            Ok(json!({ "dataset": dataset, "path": LIBRARY_PATH }))
        })
    }
}

/// `vm-boot-options`: a `BootOptions`, and `acceptConsoleLoss` when a device
/// that shows the server's screen is bound.
pub struct VmBootOptions(pub Vms);

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The devices a boot binding takes, with warnings: the same rules as passthrough, against a
/// complete picture of what the server needs now. Drives are left out: the server hands them over
/// when the VM starts, after it made sure that they aren't its own.
fn boot_binding(
    vms: &Vms,
    host: &enzimos_server_protocol::VmHost,
    vfio: &[String],
    accept_console_loss: bool,
) -> Result<(Vec<VmPci>, Vec<String>), Refusal> {
    let devices = vms.pci_devices(&vms.configs())?;
    let groups = if host.iommu {
        Ok(host.iommu_groups.clone())
    } else {
        Err(host.iommu_problem.clone().unwrap_or_default())
    };
    let planned =
        passthrough::plan("the boot binding", vfio, &devices, &groups).map_err(refusal)?;
    if planned.console_loss && !accept_console_loss {
        return Err(Refusal(
            "console-loss-unconfirmed",
            "binding the device that shows the server's screen leaves that screen dark after the restart; confirm it".into(),
        ));
    }
    let drives: Vec<&str> = devices
        .iter()
        .filter(|d| d.kind == PciKind::Storage)
        .map(|d| d.address.as_str())
        .collect();
    let bound: Vec<VmPci> = planned
        .devices
        .into_iter()
        .filter(|d| !drives.contains(&d.address.as_str()))
        .collect();
    if let Some(d) = bound.iter().find(|d| d.path.is_empty()) {
        return Err(Refusal(
            "passthrough-refused",
            format!(
                "the slot of {} can't be told, so it can't be recognised when the server starts",
                d.name
            ),
        ));
    }
    let warnings = planned
        .warnings
        .into_iter()
        .filter(|w| !w.contains("also given to"))
        .collect();
    Ok((bound, warnings))
}

/// A boot binding goes ahead only for the devices it was reviewed with.
fn same_binding(planned: &[VmPci], now: Result<Vec<VmPci>, Refusal>) -> Result<(), Refusal> {
    let now = now.map_err(|e| {
        Refusal(
            "plan-stale",
            format!("the devices cannot be bound any more: {}", e.1),
        )
    })?;
    if now != planned {
        return Err(Refusal(
            "plan-stale",
            "the devices changed since this plan; review the binding again".into(),
        ));
    }
    Ok(())
}

impl Provider for VmBootOptions {
    fn name(&self) -> &'static str {
        "vm-boot-options"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let mut options: BootOptions = serde_json::from_value(json!({
            "vfio": params["vfio"],
            "isolatedCpus": params["isolatedCpus"],
            "acsOverride": params["acsOverride"],
            "iommu": params["iommu"],
            "sriovVfs": params.get("sriovVfs").cloned().unwrap_or_else(|| json!([])),
            "gvtg": params.get("gvtg").cloned().unwrap_or(json!(false)),
        }))
        .map_err(|e| Refusal("request-invalid", e.to_string()))?;
        if let Some(why) = super::bootctl::locked() {
            return Err(Refusal("update-pending", why));
        }
        super::bootctl::require_keys()?;
        let host = vms.host();
        let mut warnings = Vec::new();
        let accept_console_loss = params["acceptConsoleLoss"] == true;
        let mut identities: Vec<VmPci> = Vec::new();
        if !options.vfio.is_empty() {
            let (planned, more) = boot_binding(vms, &host, &options.vfio, accept_console_loss)?;
            options.vfio = planned.iter().map(|d| d.address.clone()).collect();
            identities = planned;
            warnings.extend(more);
            warnings.push("Devices bound at boot are invisible to the server: it cannot use them until you remove them here and restart.".to_owned());
        }
        let online: Vec<u32> = host
            .cpus
            .iter()
            .filter(|c| c.online)
            .map(|c| c.id)
            .collect();
        options.isolated_cpus.sort_unstable();
        options.isolated_cpus.dedup();
        if let Some(cpu) = options.isolated_cpus.iter().find(|c| !online.contains(c)) {
            return Err(Refusal(
                "request-invalid",
                format!("CPU {cpu} is not online"),
            ));
        }
        if !options.isolated_cpus.is_empty() {
            if options.isolated_cpus.len() >= online.len() {
                return Err(Refusal(
                    "request-invalid",
                    "leave at least one CPU for the server".into(),
                ));
            }
            if options.isolated_cpus.contains(&0) {
                return Err(Refusal(
                    "request-invalid",
                    "CPU 0 handles the server's start-up and timers; isolate other CPUs".into(),
                ));
            }
            warnings.push(format!(
                "The server and its apps keep only CPUs {}; only VMs pinned to the isolated CPUs use them.",
                bootopts::cpu_list(&online.iter().copied().filter(|c| !options.isolated_cpus.contains(c)).collect::<Vec<_>>())
            ));
        }
        if options.acs_override {
            if !host.boot.acs_override_supported {
                return Err(Refusal(
                    "acs-unsupported",
                    "the running kernel has no ACS override patch, so the option would do nothing"
                        .into(),
                ));
            }
            warnings.push("The ACS override tells the kernel that devices are isolated when the hardware does not promise it. A device given to a VM may then read or change memory of devices still in use by the server. Use it only if you understand the risk.".to_owned());
        }
        let current = read(bootopts::CMDLINE).trim().to_owned();
        if current.is_empty() {
            return Err(Refusal(
                "unavailable",
                format!("{} is missing", bootopts::CMDLINE),
            ));
        }
        // Validate SR-IOV virtual GPU sharing configuration and normalise
        // driver names from detected host devices (never trust client driver).
        bootopts::validate_sriov_boot_options(&mut options, &host.pci).map_err(refusal)?;
        let cmdline = bootopts::apply_cmdline(&current, &options, &host.cpu_vendor, &online);
        let rules = bootopts::udev_rules(&identities);
        let sriov_rules = bootopts::sriov_udev_rules(&options.sriov_vfs);
        let mut changes = Vec::new();
        let before = &host.boot.configured;
        if before.vfio != options.vfio {
            changes.push(if options.vfio.is_empty() {
                "Keep no devices free for VMs when the server starts".to_owned()
            } else {
                format!(
                    "Keep {} free for VMs when the server starts",
                    options.vfio.join(", ")
                )
            });
        }
        if before.sriov_vfs != options.sriov_vfs {
            if options.sriov_vfs.is_empty() {
                changes.push("Stop creating SR-IOV virtual GPUs at boot".to_owned());
            } else {
                for s in &options.sriov_vfs {
                    changes.push(format!(
                        "Share GPU {} with {} virtual GPUs (SR-IOV)",
                        s.address, s.num_vfs
                    ));
                }
            }
        }
        if before.gvtg != options.gvtg {
            changes.push(if options.gvtg {
                "Turn on Intel GVT-g mediated virtual GPUs".to_owned()
            } else {
                "Turn off Intel GVT-g mediated virtual GPUs".to_owned()
            });
        }
        if before.isolated_cpus != options.isolated_cpus {
            changes.push(if options.isolated_cpus.is_empty() {
                "Isolate no CPUs".to_owned()
            } else {
                format!(
                    "Isolate CPUs {}",
                    bootopts::cpu_list(&options.isolated_cpus)
                )
            });
        }
        if before.iommu != options.iommu {
            changes.push(format!(
                "{} the IOMMU for passthrough",
                if options.iommu {
                    "Turn on"
                } else {
                    "Stop turning on"
                }
            ));
        }
        if before.acs_override != options.acs_override {
            changes.push(format!(
                "{} the ACS override",
                if options.acs_override {
                    "Turn on"
                } else {
                    "Turn off"
                }
            ));
        }
        if changes.is_empty() {
            return Err(Refusal("no-change", "nothing changes".into()));
        }
        changes.push("Build and sign a new kernel image, keeping the current one as a fallback. Restart the server to try it: if it fails to start three times, the server returns to the current boot options by itself.".to_owned());
        let next = super::bootctl::Files {
            cmdline: format!("{cmdline}\n"),
            mkinitcpio: bootopts::mkinitcpio_conf(rules.is_some(), sriov_rules.is_some()),
            udev: rules,
            sriov_udev: sriov_rules,
        };
        Ok(json!({
            "vm": { "name": "", "action": "boot-options" },
            "options": options,
            "identities": identities,
            "acceptConsoleLoss": accept_console_loss,
            "cmdlineBefore": current,
            "cmdlineAfter": cmdline,
            "next": next,
            "changes": changes,
            "commands": [["mkinitcpio", "-P"], [crate::update::SECURE_BOOT, "trial"]],
            "warnings": warnings,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            // Planned again against the host as it is now: an interface
            // brought into service since, or a card moved, refuses.
            let options: BootOptions = from_plan(&plan, "options")?;
            let planned: Vec<VmPci> = from_plan(&plan, "identities")?;
            if !options.vfio.is_empty() {
                let now = boot_binding(
                    &vms,
                    &vms.host(),
                    &options.vfio,
                    plan["acceptConsoleLoss"] == true,
                )
                .map(|(ids, _)| ids);
                same_binding(&planned, now)?;
            }
            let before = param_str(&plan, "cmdlineBefore")?;
            if read(bootopts::CMDLINE).trim() != before {
                return Err(Refusal(
                    "plan-stale",
                    "the kernel command line changed".into(),
                ));
            }
            let next: super::bootctl::Files = from_plan(&plan, "next")?;
            super::bootctl::apply(&next, &|step| progress(step))?;
            // An own ROM file can replace it, so this may fail.
            if next.udev.is_some_and(|u| u.contains(igd::RESERVED))
                && !Path::new(igd::HELPER_ROM).exists()
                && let Err(e) = run(
                    "vm-boot-options",
                    "pacman",
                    &["-S", "--noconfirm", "--needed", "enzimos-igd-rom"],
                )
            {
                tracing::warn!(%e, "cannot install the ROM for built-in graphics");
            }
            Ok(json!({ "restartNeeded": true }))
        })
    }
}

/// A foreign VM's configuration as an import accepts it: on this pool,
/// with nothing that reaches outside its own dataset.
pub fn import_config(found: &VmConfig, name: &str, pool: &str) -> Result<VmConfig, Refusal> {
    enzimos_server_vms::backup::check_config_shape(found).map_err(refusal)?;
    if found.name != name {
        return Err(Refusal(
            "vm-import-failed",
            format!("{name}/vm.json names another VM ({})", found.name),
        ));
    }
    let mut c = found.clone();
    c.pool = pool.to_owned();
    c.disks
        .retain(|d| matches!(d.source, VmDiskSource::Volume { .. }));
    c.pci.clear();
    c.mdev.clear();
    c.usb.clear();
    c.graphics = enzimos_server_protocol::VmGraphics::default();
    c.shared_folders.clear();
    c.console_loss_accepted = false;
    c.autostart.enabled = false;
    c.backup_schedule = None;
    for d in &mut c.cdroms {
        d.iso.clear();
        d.sha256.clear();
        d.transfer.clear();
    }
    Ok(c)
}

/// `vm-usb-attach`: `{name, vendorId, productId, serial?, port?}`.
/// Live-attaches a plugged-in USB device to a running VM for this run only.
pub struct VmUsbAttach(pub Vms);

impl Provider for VmUsbAttach {
    fn name(&self) -> &'static str {
        "vm-usb-attach"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        let vendor_id = param_str(params, "vendorId")?;
        let product_id = param_str(params, "productId")?;
        let serial = params["serial"].as_str().unwrap_or_default().to_owned();
        let port = params["port"].as_str().unwrap_or_default().to_owned();
        if !enzimos_server_vms::names::valid_hex4(vendor_id)
            || !enzimos_server_vms::names::valid_hex4(product_id)
        {
            return Err(Refusal(
                "request-invalid",
                "USB ids must be four lowercase hex digits".into(),
            ));
        }
        let _ = self.0.find(name)?;
        Ok(json!({
            "vm": { "name": name, "action": "usb-attach" },
            "vmPoolWarning": self.0.storage.durable_checked()?.vm_warning()?,
            "vendorId": vendor_id,
            "productId": product_id,
            "serial": serial,
            "port": port,
            "changes": [format!("Attach USB {vendor_id}:{product_id} to {name} for this run")],
            "commands": [],
            "warnings": [],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let matcher = enzimos_server_vms::usb::UsbMatcher {
                vendor_id: param_str(&plan, "vendorId")?.to_owned(),
                product_id: param_str(&plan, "productId")?.to_owned(),
                serial: plan["serial"].as_str().unwrap_or_default().to_owned(),
                port: plan["port"].as_str().unwrap_or_default().to_owned(),
            };
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            vms.storage
                .durable_checked()?
                .check_vm_warning(&plan["vmPoolWarning"])?;
            progress("attaching");
            let att = super::usb_hotplug::attach_live(&vms, &name, &matcher)?;
            Ok(serde_json::to_value(att).expect("attachment serializes"))
        })
    }
}

/// `vm-usb-detach`: `{name, vendorId, productId, serial?, port?}`.
/// Live-detaches a USB device from a running VM and stops auto-reconnecting it.
pub struct VmUsbDetach(pub Vms);

impl Provider for VmUsbDetach {
    fn name(&self) -> &'static str {
        "vm-usb-detach"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        let vendor_id = param_str(params, "vendorId")?;
        let product_id = param_str(params, "productId")?;
        let serial = params["serial"].as_str().unwrap_or_default().to_owned();
        let port = params["port"].as_str().unwrap_or_default().to_owned();
        let _ = self.0.find(name)?;
        Ok(json!({
            "vm": { "name": name, "action": "usb-detach" },
            "vendorId": vendor_id,
            "productId": product_id,
            "serial": serial,
            "port": port,
            "changes": [format!("Detach USB {vendor_id}:{product_id} from {name}")],
            "commands": [],
            "warnings": [],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let name = param_str(&plan["vm"], "name")?.to_owned();
            let matcher = enzimos_server_vms::usb::UsbMatcher {
                vendor_id: param_str(&plan, "vendorId")?.to_owned(),
                product_id: param_str(&plan, "productId")?.to_owned(),
                serial: plan["serial"].as_str().unwrap_or_default().to_owned(),
                port: plan["port"].as_str().unwrap_or_default().to_owned(),
            };
            let lock = vms.guards.vm(&name);
            let _held = hold(&lock);
            progress("detaching");
            super::usb_hotplug::detach_live(&vms, &name, &matcher)?;
            Ok(json!({ "detached": true }))
        })
    }
}

/// `vm-import`: `{pool}`. Adopts VM state this server did not create.
pub struct VmImport(pub Vms);

impl Provider for VmImport {
    fn name(&self) -> &'static str {
        "vm-import"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let pool = param_str(params, "pool")?;
        let trust::Root::Foreign(reason) = trust::root_state(pool) else {
            return Err(Refusal("no-change", format!("{pool} has no VMs to import")));
        };
        let durable = vms.storage.durable();
        if durable.shares.iter().any(|s| {
            enzimos_server_vms::names::is_reserved_dataset(&s.source)
                && s.source.starts_with(&format!("{pool}/"))
        }) {
            return Err(Refusal(
                "vm-import-failed",
                format!(
                    "{pool}/vms is shared; remove that share first, so nobody else can change the VMs"
                ),
            ));
        }
        let found = import_survey(vms, pool)?;
        Ok(json!({
            "vm": { "name": "", "action": "import", "pool": pool },
            "pool": pool,
            "tree": found.tree,
            "configs": found.configs,
            "changes": found.configs.iter().map(|c| format!("Import {}", c.name)).collect::<Vec<_>>(),
            "warnings": [
                format!("Found as {reason}."),
                "Imported VMs keep their virtual disks, firmware and TPM. Physical disks, PCI and USB devices, shared folders, drive images, autostart and backup schedules are left out: choose them again.",
            ],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let pool = param_str(&plan, "pool")?.to_owned();
            let configs: Vec<VmConfig> = from_plan(&plan, "configs")?;
            if !matches!(trust::root_state(&pool), trust::Root::Foreign(_)) {
                return Err(Refusal(
                    "plan-stale",
                    format!("{pool}/vms changed since this plan"),
                ));
            }
            let guards: Vec<_> = configs
                .iter()
                .map(|c| vms.guards.reserve(&c.name))
                .collect::<Result<_, _>>()?;
            // Exactly what was reviewed, still: the same entries and the same configurations.
            let found = import_survey(&vms, &pool)?;
            if found.tree != plan["tree"].as_str().unwrap_or_default() || found.configs != configs {
                return Err(Refusal(
                    "plan-stale",
                    format!("{pool}/vms changed since this plan; review the import again"),
                ));
            }
            progress("importing-vms");
            let tss = trust::tss_ids()?;
            let root = trust::root_dir(&pool);
            // Clean first, and trusted last: until the marker is written,
            // nothing here is used, whatever fails on the way. A marker the
            // content brought along goes before anything changes.
            trust::invalidate_marker(&root)?;
            trust::remove_rollback_journals(&root)?;
            trust::adopt(&root, tss).map_err(|e| Refusal("vm-import-failed", e))?;
            for c in &configs {
                let paths = vms.paths(&pool, &c.name)?;
                vms.write_config(&paths, c)?;
                seal(&paths)?;
            }
            import_all(
                &configs,
                |c| vms.define(c, &vms.paths(&pool, &c.name)?),
                |name| {
                    let _ = virsh("internal", &["undefine", name, "--keep-nvram"]);
                },
                || {
                    trust::stamp(
                        &root,
                        trust::root_mode(trust::VMS),
                        trust::root_group(trust::VMS)?,
                    )
                },
            )?;
            drop(guards);
            Ok(json!({ "imported": configs.iter().map(|c| c.name.clone()).collect::<Vec<_>>() }))
        })
    }
}

struct ImportSurvey {
    tree: String,
    configs: Vec<VmConfig>,
}

fn import_survey(vms: &Vms, pool: &str) -> Result<ImportSurvey, Refusal> {
    let kind = vms.pool_kind(pool)?;
    vms.storage.require_open(pool)?;
    let root = trust::root_dir(pool);
    trust::plain_dir(&root).map_err(|e| Refusal("vm-import-failed", e))?;
    let mut entries = Vec::new();
    trust::walk(&root, &mut entries).map_err(|e| Refusal("vm-import-failed", e))?;
    let tree =
        trust::tree_fingerprint(&root, &entries).map_err(|e| Refusal("vm-import-failed", e))?;
    let mut configs = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .map_err(|e| Refusal("vm-import-failed", e.to_string()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| valid_vm_name(n))
        .collect();
    names.sort();
    for name in names {
        let paths = VmPaths::new(kind, pool, &name);
        let bytes = std::fs::read(paths.config())
            .map_err(|e| Refusal("vm-import-failed", format!("{name}: {e}")))?;
        let found: VmConfig = serde_json::from_slice(&bytes)
            .map_err(|e| Refusal("vm-import-failed", format!("{name}: {e}")))?;
        let c = import_config(&found, &name, pool)?;
        if vms.configs().iter().any(|(o, _)| o.name == name) || vms.states().contains_key(&name) {
            return Err(Refusal(
                "name-taken",
                format!("a VM named {name} exists already"),
            ));
        }
        // Root reads and converts these images later (backups): never
        // through a backing or data file they name.
        for d in &c.disks {
            if let VmDiskSource::Volume {
                format: enzimos_server_protocol::VmImageFormat::Qcow2,
                ..
            } = d.source
            {
                let image = paths.volume_path(&d.id, enzimos_server_protocol::VmImageFormat::Qcow2);
                let info = run(
                    "vm-import-failed",
                    "qemu-img",
                    &["info", "--output=json", "-f", "qcow2", &image],
                )?;
                let info: Value = serde_json::from_str(&info)
                    .map_err(|e| Refusal("vm-import-failed", e.to_string()))?;
                enzimos_server_vms::backup::check_image_info(&info)
                    .map_err(|p| Refusal("vm-import-failed", format!("{name}: {}", p.1)))?;
            }
        }
        configs.push(c);
    }
    Ok(ImportSurvey { tree, configs })
}

/// Defines every imported VM and only then trusts the folder. When one cannot be defined, those
/// defined before it are undefined again and the folder stays untrusted.
fn import_all(
    configs: &[VmConfig],
    mut define: impl FnMut(&VmConfig) -> Result<(), Refusal>,
    mut undefine: impl FnMut(&str),
    trust: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    for (i, c) in configs.iter().enumerate() {
        if let Err(e) = define(c) {
            for done in &configs[..i] {
                undefine(&done.name);
            }
            return Err(e);
        }
    }
    trust().inspect_err(|_| {
        for c in configs {
            undefine(&c.name);
        }
    })
}

/// `vm-media-delete`: `{name, kind: "iso" | "rom"}`. Removes a library file
/// no VM uses, in the operation queue so it cannot race a VM getting it.
pub struct VmMediaDelete(pub Vms);

fn media_key(params: &Value) -> Result<(String, String), Refusal> {
    let name = param_str(params, "name")?.to_owned();
    let kind = param_str(params, "kind")?;
    match kind {
        "iso" if enzimos_server_vms::names::valid_iso_name(&name) => Ok((name.clone(), name)),
        "rom" if enzimos_server_vms::names::valid_rom_name(&name) => {
            Ok((name.clone(), format!("vbios/{name}")))
        }
        _ => Err(Refusal("request-invalid", "not a library file".into())),
    }
}

impl Provider for VmMediaDelete {
    fn name(&self) -> &'static str {
        "vm-media-delete"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (name, key) = media_key(params)?;
        let users = media_users(&self.0, &name);
        if !users.is_empty() {
            return Err(Refusal(
                "media-in-use",
                format!(
                    "{name} is used by {}; remove it there first",
                    users.join(", ")
                ),
            ));
        }
        if media::open(&key).is_err() {
            return Err(Refusal(
                "not-found",
                format!("{name} is not in the library"),
            ));
        }
        Ok(
            json!({ "vm": { "name": "", "action": "media-delete" }, "name": name, "kind": params["kind"], "erases": name }),
        )
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let vms = self.0.clone();
        blocking(move || {
            let (name, key) = media_key(&plan)?;
            let users = media_users(&vms, &name);
            if !users.is_empty() {
                return Err(Refusal(
                    "media-in-use",
                    format!("{name} is used by {}", users.join(", ")),
                ));
            }
            media::remove(&key).map_err(|e| Refusal("command-failed", e.to_string()))?;
            Ok(json!({ "deleted": name }))
        })
    }
}

fn media_users(vms: &Vms, name: &str) -> Vec<String> {
    vms.configs()
        .into_iter()
        .filter(|(c, _)| {
            c.cdroms.iter().any(|d| d.iso == name) || c.pci.iter().any(|p| p.rom == name)
        })
        .map(|(c, _)| c.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{VmDisk, VmDiskBus, VmOs};

    use enzimos_server_vms::presets::preset;

    fn base() -> (VmConfig, VmPaths) {
        let mut c = preset(VmOs::Linux, "deb", "tank", "debian.iso", &[]);
        c.uuid = "6f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5b".into();
        (c, VmPaths::new(PoolKind::Zfs, "tank", "deb"))
    }

    #[test]
    fn an_interrupted_rollback_is_retried_with_the_settings_from_before() {
        let d = tempfile::tempdir().unwrap();
        let journal = d.path().join("deb.rollback").to_string_lossy().into_owned();
        let (before, _) = base();
        let mut snap = before.clone();
        snap.pool = "oldpool".into();
        snap.autostart.enabled = true;
        snap.shared_folders.push(
            serde_json::from_value(json!({"share": "media", "tag": "media", "readOnly": false}))
                .unwrap(),
        );
        // Interrupted after: 1 the journal, 2 the restored files, 3 the
        // merged configuration; then rolled back again.
        for step in 1..=3 {
            let _ = std::fs::remove_file(&journal);
            let mut on_disk = before.clone();
            let host = begin_rollback(&journal, &on_disk).unwrap();
            if step >= 2 {
                on_disk = snap.clone();
            }
            if step >= 3 {
                on_disk = keep_host_side(&snap, &host);
            }
            let discovered = pending_host_side(&journal, "deb").unwrap_or(on_disk);
            // Even handed what the snapshot brought back, a retry keeps the
            // first attempt's settings.
            let direct = begin_rollback(&journal, &snap).unwrap();
            assert_eq!(direct.autostart, before.autostart, "step {step}");
            assert!(direct.shared_folders.is_empty(), "step {step}");
            let again = begin_rollback(&journal, &discovered).unwrap();
            let done = keep_host_side(&snap, &again);
            assert_eq!(done.autostart, before.autostart, "step {step}");
            assert!(done.shared_folders.is_empty(), "step {step}");
            assert_eq!(
                (done.pool.as_str(), done.name.as_str()),
                ("tank", "deb"),
                "step {step}"
            );
        }
        let foreign =
            json!({"server": "another", "name": "deb", "uuid": snap.uuid, "hostSide": snap});
        std::fs::write(&journal, foreign.to_string()).unwrap();
        assert!(pending_host_side(&journal, "deb").is_none());
    }

    #[test]
    fn rollback_checks_identity_and_preserves_host_permissions() {
        let (current, _) = base();
        let mut renamed = current.clone();
        renamed.pool = "oldpool".into();
        assert!(
            check_rollback(&current, &renamed).is_ok(),
            "a pool renamed since is fine"
        );
        let merged = keep_host_side(&renamed, &current);
        assert_eq!(merged.pool, "tank", "bound to the pool it is on now");
        let mut other = current.clone();
        other.uuid = "0f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5c".into();
        assert_eq!(
            check_rollback(&current, &other).unwrap_err().0,
            "snapshot-foreign"
        );
        {
            let (old, paths) = base();
            let mut new = old.clone();
            new.pool = "other".into();
            assert_eq!(diff(&old, &new, &paths).unwrap_err().0, "request-invalid");
        }
        let mut attached = current.clone();
        attached.disks[0].source = VmDiskSource::Physical {
            disk_id: "x".into(),
            by_id: "/dev/disk/by-id/x".into(),
            model: "m".into(),
            serial: "s".into(),
            size_bytes: 1,
        };
        assert_eq!(
            check_rollback(&attached, &current).unwrap_err().0,
            "vm-disk-conflict"
        );
        attached.disks[0].id = "disk1".into();
        check_rollback(&attached, &current).unwrap();
        assert_eq!(keep_host_side(&current, &attached).disks.len(), 2);
        a_roll_back_never_brings_back_host_access_from_the_snapshot();
    }

    fn a_roll_back_never_brings_back_host_access_from_the_snapshot() {
        let (current, _) = base();
        let mut old = current.clone();
        old.autostart.enabled = true;
        old.usb.push(enzimos_server_protocol::VmUsb {
            vendor_id: "0781".into(),
            product_id: "5581".into(),
            name: "USB drive".into(),
            serial: String::new(),
            port: String::new(),
        });
        old.shared_folders.push(
            serde_json::from_value(json!({"share": "media", "tag": "media", "readOnly": false}))
                .unwrap(),
        );
        old.backup_schedule = None;
        old.memory.max_bytes *= 2;
        let merged = keep_host_side(&old, &current);
        assert_eq!(merged.autostart, current.autostart);
        assert!(merged.usb.is_empty() && merged.shared_folders.is_empty());
        assert_eq!(merged.networks, current.networks);
        assert_eq!(
            merged.memory, old.memory,
            "the machine itself is the snapshot's"
        );
    }

    #[test]
    fn a_boot_binding_is_planned_again_before_it_is_applied() {
        let card = |vendor: &str, device: &str| VmPci {
            address: "0000:02:00.0".into(),
            vendor_id: vendor.into(),
            device_id: device.into(),
            name: String::new(),
            rom: String::new(),
            rom_sha256: String::new(),
            path: "pci0000:00/1c.0/00.0".into(),
            serial: String::new(),
        };
        let gpu = card("10de", "2504");
        assert!(same_binding(std::slice::from_ref(&gpu), Ok(vec![gpu.clone()])).is_ok());
        let other = card("1002", "73bf");
        assert_eq!(
            same_binding(std::slice::from_ref(&gpu), Ok(vec![other]))
                .unwrap_err()
                .0,
            "plan-stale"
        );
        let refused = Err(Refusal(
            "passthrough-refused",
            "carries the server's network (enp2s0)".into(),
        ));
        let e = same_binding(&[gpu], refused).unwrap_err();
        assert_eq!(e.0, "plan-stale");
        assert!(e.1.contains("server's network"));
    }

    fn a_deletion_counts_every_snapshot_it_erases() {
        let inventory = [
            "tank/vms/win11@vm-20261218-101500".to_owned(),
            "tank/vms/win11/disk0@vm-20261218-101500".to_owned(),
            "tank/vms/win11/disk1@vm-20261218-101500".to_owned(),
            "tank/vms/win11@autosnap_2026-12-01".to_owned(),
            "tank/vms/win11/disk0@manual".to_owned(),
        ];
        assert_eq!(
            snapshot_summary(PoolKind::Zfs, &inventory),
            "3 snapshots (2 not made by this server)"
        );
        assert_eq!(
            snapshot_summary(PoolKind::Btrfs, &["vm-20261218-101500".to_owned()]),
            "1 snapshot"
        );
        assert_eq!(snapshot_summary(PoolKind::Zfs, &[]), "0 snapshots");
        let btrfs = ["daily@Sunday".to_owned(), "weekly@Sunday".to_owned()];
        assert_eq!(
            snapshot_summary(PoolKind::Btrfs, &btrfs),
            "2 snapshots (2 not made by this server)"
        );
    }

    #[test]
    fn deletion_counts_and_erases_only_reviewed_snapshots() {
        let planned = json!(["tank/vms/win11/disk0@vm-1", "tank/vms/win11@vm-1"]);
        let same = vec![
            "tank/vms/win11/disk0@vm-1".to_owned(),
            "tank/vms/win11@vm-1".to_owned(),
        ];
        assert!(same_inventory(&planned, Ok(same.clone())).is_ok());
        let mut taken = same.clone();
        taken.push("tank/vms/win11@vm-2".into());
        assert_eq!(
            same_inventory(&planned, Ok(taken)).unwrap_err().0,
            "plan-stale"
        );
        let failed = Err(Refusal("vm-state-unknown", "zfs list failed".into()));
        assert_eq!(
            same_inventory(&planned, failed).unwrap_err().0,
            "vm-state-unknown"
        );
        assert_eq!(
            same_inventory(&json!(null), Ok(same)).unwrap_err().0,
            "plan-invalid"
        );
        a_deletion_counts_every_snapshot_it_erases();
    }

    #[test]
    fn rollback_refuses_ambiguous_inventories() {
        let v = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let (back, remove) =
            rollback_volumes(&v(&["disk0"]), &v(&["disk0", "disk1"]), &v(&["disk0"])).unwrap();
        assert_eq!((back, remove), (v(&["disk0"]), v(&["disk1"])));
        // A volume the snapshot needs but whose snapshot lookup found
        // nothing is never treated as added later.
        assert_eq!(
            rollback_volumes(
                &v(&["disk0", "disk1"]),
                &v(&["disk0", "disk1"]),
                &v(&["disk0"])
            )
            .unwrap_err()
            .0,
            "snapshot-incomplete"
        );
        assert_eq!(
            rollback_volumes(&v(&["disk0"]), &v(&[]), &v(&[]))
                .unwrap_err()
                .0,
            "snapshot-incomplete"
        );
        assert_eq!(
            rollback_volumes(
                &v(&["disk0"]),
                &v(&["disk0", "disk2"]),
                &v(&["disk0", "disk2"])
            )
            .unwrap_err()
            .0,
            "snapshot-incomplete"
        );
    }

    fn copies_never_carry_devices_or_identity() {
        let (mut c, _) = base();
        c.usb = vec![enzimos_server_protocol::VmUsb {
            vendor_id: "046d".into(),
            product_id: "c52b".into(),
            name: "r".into(),
            serial: String::new(),
            port: String::new(),
        }];
        c.pci = vec![VmPci {
            address: "0000:02:00.0".into(),
            vendor_id: "1".into(),
            device_id: "2".into(),
            name: "g".into(),
            rom: String::new(),
            rom_sha256: String::new(),
            path: String::new(),
            serial: String::new(),
        }];
        c.mdev.push(enzimos_server_protocol::VmMdev {
            parent_address: "0000:02:00.0".into(),
            type_name: "virtual".into(),
            uuid: "assigned".into(),
            name: String::new(),
            display: true,
        });
        c.console_loss_accepted = true;
        c.autostart.enabled = true;
        let copy = clone_config(&c, "copy", true, 5, "u".into());
        assert!(
            copy.usb.is_empty()
                && copy.pci.is_empty()
                && copy.mdev.is_empty()
                && !copy.console_loss_accepted
                && !copy.autostart.enabled
        );
        assert!(copy.template && copy.networks.iter().all(|n| n.mac.is_empty()));
        assert_eq!((copy.uuid.as_str(), copy.created_at), ("u", 5));
    }

    fn a_failed_import_trusts_nothing() {
        use std::cell::RefCell;
        let mut a = base().0;
        a.name = "a".into();
        let mut b = a.clone();
        b.name = "b".into();
        let both = [a, b];
        for fail_at in ["a", "b"] {
            let undefined = RefCell::new(Vec::new());
            let trusted = RefCell::new(false);
            let r = import_all(
                &both,
                |c| {
                    if c.name == fail_at {
                        Err(Refusal("vm-define-failed", "x".into()))
                    } else {
                        Ok(())
                    }
                },
                |n| undefined.borrow_mut().push(n.to_owned()),
                || {
                    *trusted.borrow_mut() = true;
                    Ok(())
                },
            );
            assert!(r.is_err());
            assert!(!*trusted.borrow(), "the folder stays untrusted");
            let expect: Vec<String> = if fail_at == "b" {
                vec!["a".into()]
            } else {
                vec![]
            };
            assert_eq!(
                *undefined.borrow(),
                expect,
                "VMs defined before the failure are undefined"
            );
        }
        let undefined = RefCell::new(Vec::new());
        let r = import_all(
            &both,
            |_| Ok(()),
            |n| undefined.borrow_mut().push(n.to_owned()),
            || Err(Refusal("state-write-failed", "x".into())),
        );
        assert!(r.is_err());
        assert_eq!(
            *undefined.borrow(),
            ["a", "b"],
            "nothing stays defined when the marker cannot be written"
        );
        assert!(import_all(&both, |_| Ok(()), |_| panic!("undefined"), || Ok(())).is_ok());
    }

    #[test]
    fn imports_and_copies_cannot_inherit_identity_devices_or_trust() {
        let (mut c, _) = base();
        c.disks.push(VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Sata,
            source: VmDiskSource::Physical {
                disk_id: "x".into(),
                by_id: "/dev/disk/by-id/x".into(),
                model: "m".into(),
                serial: "s".into(),
                size_bytes: 1,
            },
        });
        c.autostart.enabled = true;
        let i = import_config(&c, "deb", "fast").unwrap();
        assert_eq!(i.pool, "fast");
        assert_eq!(i.disks.len(), 1);
        assert!(!i.autostart.enabled && i.cdroms.iter().all(|d| d.iso.is_empty()));
        assert!(import_config(&c, "other", "fast").is_err());
        copies_never_carry_devices_or_identity();
        a_failed_import_trusts_nothing();
    }

    #[test]
    fn library_names_stay_in_the_library() {
        assert_eq!(
            media_key(&json!({"name": "a.iso", "kind": "iso"}))
                .unwrap()
                .1,
            "a.iso"
        );
        assert_eq!(
            media_key(&json!({"name": "gpu.rom", "kind": "rom"}))
                .unwrap()
                .1,
            "vbios/gpu.rom"
        );
        for bad in [
            json!({"name": "../x.iso", "kind": "iso"}),
            json!({"name": "a/b.rom", "kind": "rom"}),
            json!({"name": ".x.rom", "kind": "rom"}),
            json!({"name": "a.iso", "kind": "x"}),
        ] {
            assert!(media_key(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mdev_cleanup_writes_remove_file_for_valid_uuids_only() {
        let dir = tempfile::tempdir().unwrap();
        let uuid = "11111111-2222-4333-8444-555555555555";
        let remove = dir
            .path()
            .join(format!("sys/bus/mdev/devices/{uuid}/remove"));
        std::fs::create_dir_all(remove.parent().unwrap()).unwrap();
        std::fs::write(&remove, "").unwrap();
        remove_mdev_instances(
            dir.path(),
            &[uuid.into(), "../escape".into(), String::new()],
        );
        assert_eq!(std::fs::read_to_string(&remove).unwrap(), "1\n");
    }
}
