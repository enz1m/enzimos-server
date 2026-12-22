//! Checks a VM configuration against the host before it is created or
//! changed. Refusals are definite; warnings are shown in the plan.

use std::collections::BTreeSet;

use enzimos_server_protocol::{
    HostCpu, HostInterface, PassthroughDisk, PoolKind, VmConfig, VmDiskBus, VmDiskSource,
    VmFirmware, VmImageFormat, VmNetworkMode, VmOs,
};

use crate::host::Memory;
use crate::names::{valid_hex4, valid_mac, valid_tag, valid_uuid, valid_vm_name};
use crate::{GIB, MIB, Problem, problem};

pub const MIN_MEMORY: u64 = 128 * MIB;
pub const MAX_DISK: u64 = 64 * 1024 * GIB;
pub const MAX_VCPUS: u32 = 255;
pub const MAX_DISKS: usize = 16;
pub const MAX_CDROMS: usize = 4;
pub const MAX_NICS: usize = 8;
pub const MAX_AUTOSTART_DELAY: u32 = 600;
pub const MAX_BACKUPS_KEPT: u32 = 100;
/// Memory left for the server itself when checking a VM's size.
pub const HOST_RESERVE: u64 = GIB;

/// What the host offers, for checking.
#[derive(Debug, Clone, Default)]
pub struct HostView {
    pub cpus: Vec<HostCpu>,
    pub memory: Memory,
    pub interfaces: Vec<HostInterface>,
    pub pools: Vec<(String, PoolKind)>,
    /// Share names, and whether each is read-only.
    pub shares: Vec<(String, bool)>,
    pub library: Vec<String>,
    pub disks: Vec<PassthroughDisk>,
    /// Every other VM.
    pub others: Vec<VmConfig>,
}

impl HostView {
    pub fn pool_kind(&self, pool: &str) -> Option<PoolKind> {
        self.pools.iter().find(|(n, _)| n == pool).map(|(_, k)| *k)
    }
}

pub fn vcpus(c: &VmConfig) -> u32 {
    c.cpu
        .sockets
        .saturating_mul(c.cpu.cores)
        .saturating_mul(c.cpu.threads)
}

/// Checks `c`; returns the warnings to show.
pub fn check(c: &VmConfig, host: &HostView) -> Result<Vec<String>, Problem> {
    let mut warnings = Vec::new();
    let bad = |detail: String| Err(problem("request-invalid", detail));
    if !valid_vm_name(&c.name) {
        return bad("a VM's name is lowercase letters, digits and dashes, starting with a letter, at most 32 characters".into());
    }
    if host.others.iter().any(|o| o.name == c.name) {
        return Err(problem(
            "name-taken",
            format!("a VM named {} exists", c.name),
        ));
    }
    if c.description.chars().count() > 500
        || c.description
            .chars()
            .any(|ch| ch.is_control() && ch != '\n')
    {
        return bad("the description is at most 500 characters".into());
    }
    if !c.uuid.is_empty() && !valid_uuid(&c.uuid) {
        return bad("the UUID is not valid".into());
    }
    let kind = host
        .pool_kind(&c.pool)
        .ok_or_else(|| problem("pool-not-found", format!("there is no pool {}", c.pool)))?;

    // Processors.
    let n = vcpus(c);
    if c.cpu.sockets == 0 || c.cpu.cores == 0 || c.cpu.threads == 0 || n > MAX_VCPUS {
        return bad(format!(
            "sockets × cores × threads must be 1 to {MAX_VCPUS}"
        ));
    }
    let online: Vec<u32> = host
        .cpus
        .iter()
        .filter(|c| c.online)
        .map(|c| c.id)
        .collect();
    if !online.is_empty() && n as usize > online.len() {
        return bad(format!(
            "{n} virtual CPUs is more than this server's {} CPUs",
            online.len()
        ));
    }
    if !c.cpu.pinning.is_empty() {
        if c.cpu.pinning.len() != n as usize {
            return bad(format!("pin all {n} virtual CPUs or none"));
        }
        let unique: BTreeSet<_> = c.cpu.pinning.iter().collect();
        if unique.len() != c.cpu.pinning.len() {
            return bad("each virtual CPU needs its own host CPU".into());
        }
        if let Some(cpu) = c.cpu.pinning.iter().find(|p| !online.contains(p)) {
            return bad(format!("host CPU {cpu} is not online"));
        }
        for other in &host.others {
            let shared: Vec<_> = other
                .cpu
                .pinning
                .iter()
                .filter(|p| c.cpu.pinning.contains(p))
                .collect();
            if !shared.is_empty() {
                warnings.push(format!(
                    "{} is pinned to some of the same CPUs; both slow down when they run together.",
                    other.name
                ));
            }
        }
        if c.cpu.pinning.contains(&0) {
            warnings.push("CPU 0 also handles much of the server's own work; pinning a VM to it can make both slower.".into());
        }
    }

    // Memory.
    let m = &c.memory;
    if m.max_bytes < MIN_MEMORY || !m.max_bytes.is_multiple_of(MIB) {
        return bad("memory must be at least 128 MiB, in whole MiB".into());
    }
    if host.memory.total > 0 && m.max_bytes > host.memory.total.saturating_sub(HOST_RESERVE) {
        return bad(format!(
            "this server has {} GiB of memory; leave at least 1 GiB for the server itself",
            host.memory.total / GIB
        ));
    }
    if m.current_bytes > m.max_bytes
        || m.current_bytes < MIN_MEMORY
        || !m.current_bytes.is_multiple_of(MIB)
    {
        return bad("the starting memory must be between 128 MiB and the maximum".into());
    }
    if !m.balloon && m.current_bytes != m.max_bytes {
        return bad("without a balloon the VM always has its maximum memory".into());
    }
    if m.hugepages {
        if m.balloon {
            return Err(problem(
                "balloon-with-hugepages",
                "huge pages stay reserved for the VM, so a balloon cannot give them back; turn one of them off",
            ));
        }
        let page = host.memory.hugepage_size.max(2 * MIB);
        if !m.max_bytes.is_multiple_of(page) {
            return bad(format!(
                "with huge pages, memory must be a multiple of {} MiB",
                page / MIB
            ));
        }
        warnings.push(format!(
            "{} GiB is reserved as huge pages when the VM starts and stays unavailable to the server and apps while it runs.",
            m.max_bytes as f64 / GIB as f64
        ));
    }
    let committed: u64 = host
        .others
        .iter()
        .filter(|o| o.autostart.enabled)
        .map(|o| o.memory.max_bytes)
        .sum();
    if c.autostart.enabled
        && host.memory.total > 0
        && committed + m.max_bytes > host.memory.total.saturating_sub(HOST_RESERVE)
    {
        warnings.push("The VMs that start with the server need more memory than it has; some may fail to start.".into());
    }

    // Firmware.
    if c.firmware == VmFirmware::UefiSecureBoot && c.os == VmOs::Generic {
        warnings.push("Secure Boot starts only systems signed with Microsoft's keys.".into());
    }
    if c.os == VmOs::Windows11 && (!c.tpm || c.firmware != VmFirmware::UefiSecureBoot) {
        warnings.push("Windows 11 Setup refuses to install without a TPM and Secure Boot.".into());
    }
    if c.firmware == VmFirmware::Bios && !c.pci.is_empty() {
        warnings.push("Most GPUs need UEFI to work when passed through.".into());
    }

    // Disks.
    if c.disks.len() > MAX_DISKS {
        return bad(format!("at most {MAX_DISKS} disks"));
    }
    let mut ids = BTreeSet::new();
    for disk in &c.disks {
        let numbered = crate::names::valid_disk_id(&disk.id);
        if !numbered || !ids.insert(disk.id.as_str()) {
            return bad(format!(
                "disk ids are disk0, disk1, ...; {} is not",
                disk.id
            ));
        }
        match &disk.source {
            VmDiskSource::Volume { size_bytes, format } => {
                if *size_bytes < GIB || *size_bytes > MAX_DISK || size_bytes % MIB != 0 {
                    return bad(format!(
                        "{}: a disk is 1 GiB to 64 TiB, in whole MiB",
                        disk.id
                    ));
                }
                if *format == VmImageFormat::Qcow2 && kind == PoolKind::Zfs {
                    return bad(
                        "ZFS pools hold disks as volumes; qcow2 images are for btrfs pools".into(),
                    );
                }
            }
            VmDiskSource::Physical { disk_id, by_id, .. } => {
                let found = host.disks.iter().find(|d| &d.disk_id == disk_id).ok_or_else(|| {
                    problem(
                        "disk-unavailable",
                        format!("{disk_id} cannot be given to a VM: it is the system disk, in a pool or imported, or it is gone"),
                    )
                })?;
                if &found.by_id != by_id {
                    return Err(problem(
                        "plan-stale",
                        format!("{disk_id} moved to {}", found.by_id),
                    ));
                }
                if let Some(other) = found.used_by.iter().find(|u| **u != c.name) {
                    return Err(problem(
                        "disk-unavailable",
                        format!("{} is already given to {other}", found.model),
                    ));
                }
                if !found.contents.is_empty() {
                    warnings.push(format!(
                        "{} {} holds {}. The VM can read and change everything on it.",
                        found.model, found.serial, found.contents
                    ));
                }
            }
        }
        if disk.bus != VmDiskBus::Sata
            && c.os == VmOs::Windows11
            && !c
                .cdroms
                .iter()
                .any(|d| crate::presets::is_virtio_driver_iso(&d.iso))
        {
            warnings.push(format!(
                "{} uses virtio: Windows Setup needs the virtio drivers to see it. Add the virtio-win ISO to the library.",
                disk.id
            ));
        }
    }
    if c.disks.is_empty() && c.cdroms.iter().all(|d| d.iso.is_empty()) {
        warnings.push("The VM has no disk and no ISO, so it has nothing to start from.".into());
    }

    // Drives.
    if c.cdroms.len() > MAX_CDROMS {
        return bad(format!("at most {MAX_CDROMS} CD/DVD drives"));
    }
    for drive in &c.cdroms {
        if !drive.iso.is_empty() && !host.library.contains(&drive.iso) {
            return Err(problem(
                "iso-not-found",
                format!("{} is not in the ISO library", drive.iso),
            ));
        }
    }

    // Network.
    if c.networks.len() > MAX_NICS {
        return bad(format!("at most {MAX_NICS} network adapters"));
    }
    let mut macs = BTreeSet::new();
    let taken: BTreeSet<&str> = host
        .others
        .iter()
        .flat_map(|o| o.networks.iter().map(|n| n.mac.as_str()))
        .collect();
    for nic in &c.networks {
        if !nic.mac.is_empty() {
            if !valid_mac(&nic.mac) {
                return bad(format!(
                    "{} is not a unicast MAC address in lowercase",
                    nic.mac
                ));
            }
            if !macs.insert(nic.mac.as_str()) || taken.contains(nic.mac.as_str()) {
                return Err(problem("mac-taken", format!("{} is already used", nic.mac)));
            }
        }
        match &nic.mode {
            VmNetworkMode::Nat => {}
            VmNetworkMode::Lan { interface } => {
                let i = host
                    .interfaces
                    .iter()
                    .find(|i| &i.name == interface)
                    .ok_or_else(|| {
                        problem(
                            "interface-not-found",
                            format!("there is no network interface {interface}"),
                        )
                    })?;
                match i.kind.as_str() {
                    "ethernet" => {}
                    "wifi" => {
                        return Err(problem(
                            "interface-unsuitable",
                            format!(
                                "{interface} is Wi-Fi, which cannot give a VM its own address on the home network; use NAT or a wired interface"
                            ),
                        ));
                    }
                    _ => return bad(format!("{interface} is a bridge; choose it as a bridge")),
                }
                if !i.up {
                    warnings.push(format!("{interface} is not connected."));
                }
            }
            VmNetworkMode::Bridge { bridge } => {
                if !host
                    .interfaces
                    .iter()
                    .any(|i| &i.name == bridge && i.kind == "bridge")
                {
                    return Err(problem(
                        "interface-not-found",
                        format!("there is no bridge {bridge}"),
                    ));
                }
            }
        }
    }
    if c.networks
        .iter()
        .any(|n| matches!(n.mode, VmNetworkMode::Lan { .. }))
    {
        warnings.push("On the home network directly, the VM gets its own address, but the server itself cannot reach it; other devices can.".into());
    }

    // Graphics (3D acceleration).
    if c.graphics.vulkan && !c.graphics.accel3d {
        return bad("Vulkan (Venus) requires 3D acceleration to be turned on".into());
    }
    if !c.graphics.render_node.is_empty() {
        let valid_node = c
            .graphics
            .render_node
            .strip_prefix("/dev/dri/renderD")
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()));
        if !valid_node {
            return bad("render node must be a /dev/dri/renderD<N> path".into());
        }
    }
    if c.graphics.accel3d && c.os == VmOs::Windows11 {
        warnings.push("3D acceleration (VirGL/Venus) is designed for Linux guests with Mesa drivers; Windows guests fall back to basic display unless a GPU is passed through.".into());
    }

    // Mediated GPUs (Intel GVT-g / NVIDIA vGPU).
    let mut mdev_uuids = BTreeSet::new();
    for m in &c.mdev {
        if !crate::names::valid_pci_address(&m.parent_address) {
            return bad(format!("{} is not a PCI address", m.parent_address));
        }
        if m.type_name.is_empty()
            || !m
                .type_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return bad(format!("{} is not a mediated device type", m.type_name));
        }
        if !m.uuid.is_empty() {
            if !valid_uuid(&m.uuid) {
                return bad("mediated device UUID is not valid".into());
            }
            if !mdev_uuids.insert(m.uuid.as_str()) {
                return bad(format!("mediated device {} is listed twice", m.uuid));
            }
        }
    }

    // USB and shared folders. PCI devices are planned in `passthrough`.
    let mut usb = BTreeSet::new();
    for dev in &c.usb {
        if !valid_hex4(&dev.vendor_id) || !valid_hex4(&dev.product_id) {
            return bad("USB ids are four lowercase hex digits".into());
        }
        // Allow two identical VID:PID devices when disambiguated by distinct
        // serial number or physical port path.
        let key = (
            dev.vendor_id.as_str(),
            dev.product_id.as_str(),
            dev.serial.as_str(),
            dev.port.as_str(),
        );
        if !usb.insert(key) {
            return bad(format!("{} is listed twice", dev.name));
        }
        let dev_matcher = crate::usb::UsbMatcher::from_config(dev);
        if let Some(other) = host.others.iter().find(|o| {
            o.usb
                .iter()
                .any(|u| dev_matcher.same_identity(&crate::usb::UsbMatcher::from_config(u)))
        }) {
            warnings.push(format!(
                "{} is also given to {}; whichever starts first gets it.",
                dev.name, other.name
            ));
        }
    }
    let mut tags = BTreeSet::new();
    for folder in &c.shared_folders {
        let Some((_, read_only)) = host.shares.iter().find(|(n, _)| *n == folder.share) else {
            return Err(problem(
                "share-not-found",
                format!("there is no share {}", folder.share),
            ));
        };
        if *read_only && !folder.read_only {
            return Err(problem(
                "read-only",
                format!(
                    "{} is read-only; add it to the VM as read-only",
                    folder.share
                ),
            ));
        }
        if !valid_tag(&folder.tag) || !tags.insert(folder.tag.as_str()) {
            return bad(format!(
                "{}: mount tags are unique, up to 36 letters, digits, - and _",
                folder.tag
            ));
        }
    }
    if !c.shared_folders.is_empty() && c.os == VmOs::Windows11 {
        warnings.push("Windows needs WinFsp and the virtio-fs service (from the virtio-win ISO) to open shared folders.".into());
    }

    // Start and backups.
    if c.autostart.delay_seconds > MAX_AUTOSTART_DELAY || c.autostart.order > 1000 {
        return bad(format!(
            "the start delay is at most {MAX_AUTOSTART_DELAY} seconds and the order at most 1000"
        ));
    }
    if c.template && c.autostart.enabled {
        return bad("templates cannot start with the server".into());
    }
    if let Some(s) = &c.backup_schedule {
        if s.hour > 23 || s.weekday > 6 || s.keep == 0 || s.keep > MAX_BACKUPS_KEPT {
            return bad(format!(
                "backups run at hour 0–23 on weekday 0–6 and keep 1–{MAX_BACKUPS_KEPT}"
            ));
        }
        if host.pool_kind(&s.pool).is_none() {
            return Err(problem(
                "pool-not-found",
                format!("there is no pool {}", s.pool),
            ));
        }
        if s.pool == c.pool {
            warnings.push("Backups on the VM's own pool do not survive losing that pool; choose another pool if you have one.".into());
        }
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset;
    use enzimos_server_protocol::{
        VmBackupFrequency, VmBackupSchedule, VmDisk, VmNetwork, VmNicModel, VmSharedFolder, VmUsb,
    };

    fn host() -> HostView {
        HostView {
            cpus: (0..8)
                .map(|id| HostCpu {
                    id,
                    core: id / 2,
                    socket: 0,
                    online: id != 7,
                })
                .collect(),
            memory: Memory {
                total: 32 * GIB,
                available: 20 * GIB,
                hugepage_size: 2 * MIB,
                ..Memory::default()
            },
            interfaces: vec![
                HostInterface {
                    name: "enp3s0".into(),
                    kind: "ethernet".into(),
                    up: true,
                    default_route: true,
                },
                HostInterface {
                    name: "wlan0".into(),
                    kind: "wifi".into(),
                    up: true,
                    default_route: false,
                },
                HostInterface {
                    name: "br0".into(),
                    kind: "bridge".into(),
                    up: true,
                    default_route: false,
                },
            ],
            pools: vec![
                ("tank".into(), PoolKind::Zfs),
                ("fast".into(), PoolKind::Btrfs),
            ],
            shares: vec![("media".into(), false), ("archive".into(), true)],
            library: vec!["debian.iso".into()],
            disks: vec![PassthroughDisk {
                disk_id: "wwn-0x5".into(),
                by_id: "/dev/disk/by-id/wwn-0x5".into(),
                model: "WD Blue".into(),
                serial: "W1".into(),
                size_bytes: 1000 * GIB,
                contents: "ntfs \"Games\"".into(),
                used_by: vec![],
            }],
            others: vec![],
        }
    }

    fn linux() -> VmConfig {
        preset(VmOs::Linux, "deb", "tank", "debian.iso", &[])
    }

    fn code(c: &VmConfig, h: &HostView) -> &'static str {
        check(c, h).unwrap_err().0
    }

    #[test]
    fn presets_pass() {
        assert_eq!(check(&linux(), &host()).unwrap(), Vec::<String>::new());
        let win = preset(VmOs::Windows11, "win", "tank", "", &[]);
        let w = check(&win, &host()).unwrap();
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn names_pools_and_duplicates() {
        let mut c = linux();
        c.name = "Deb".into();
        assert_eq!(code(&c, &host()), "request-invalid");
        let mut c = linux();
        c.pool = "nope".into();
        assert_eq!(code(&c, &host()), "pool-not-found");
        let mut h = host();
        h.others.push(linux());
        assert_eq!(code(&linux(), &h), "name-taken");
    }

    #[test]
    fn cpus_and_pinning() {
        let mut c = linux();
        c.cpu.cores = 8; // 7 online
        assert!(check(&c, &host()).unwrap_err().1.contains("more than"));
        let mut c = linux();
        c.cpu.pinning = vec![2];
        assert!(check(&c, &host()).unwrap_err().1.contains("pin all 2"));
        c.cpu.pinning = vec![2, 2];
        assert!(
            check(&c, &host())
                .unwrap_err()
                .1
                .contains("its own host CPU")
        );
        c.cpu.pinning = vec![2, 7];
        assert!(check(&c, &host()).unwrap_err().1.contains("not online"));
        c.cpu.pinning = vec![0, 1];
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("CPU 0"))
        );
        let mut h = host();
        let mut other = linux();
        other.name = "other".into();
        other.cpu.pinning = vec![1, 2];
        h.others.push(other);
        c.cpu.pinning = vec![2, 3];
        assert!(
            check(&c, &h)
                .unwrap()
                .iter()
                .any(|w| w.contains("same CPUs"))
        );
    }

    #[test]
    fn memory_balloon_and_hugepages() {
        let mut c = linux();
        c.memory.max_bytes = 32 * GIB;
        c.memory.current_bytes = 32 * GIB;
        assert!(
            check(&c, &host())
                .unwrap_err()
                .1
                .contains("leave at least 1 GiB")
        );
        let mut c = linux();
        c.memory.current_bytes = c.memory.max_bytes + MIB;
        assert_eq!(code(&c, &host()), "request-invalid");
        c.memory.balloon = false;
        c.memory.current_bytes = 2 * GIB;
        assert!(
            check(&c, &host())
                .unwrap_err()
                .1
                .contains("without a balloon")
        );
        let mut c = linux();
        c.memory.hugepages = true;
        assert_eq!(code(&c, &host()), "balloon-with-hugepages");
        c.memory.balloon = false;
        c.memory.current_bytes = c.memory.max_bytes;
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("huge pages"))
        );
        c.memory.max_bytes = 4 * GIB + MIB;
        c.memory.current_bytes = c.memory.max_bytes;
        assert!(
            check(&c, &host())
                .unwrap_err()
                .1
                .contains("multiple of 2 MiB")
        );
    }

    #[test]
    fn disks() {
        let mut c = linux();
        c.disks[0].source = VmDiskSource::Volume {
            size_bytes: 10 * GIB,
            format: VmImageFormat::Qcow2,
        };
        assert!(check(&c, &host()).unwrap_err().1.contains("btrfs"));
        c.pool = "fast".into();
        assert!(check(&c, &host()).is_ok());
        c.disks[0].source = VmDiskSource::Volume {
            size_bytes: MIB,
            format: VmImageFormat::Raw,
        };
        assert_eq!(code(&c, &host()), "request-invalid");
        let mut c = linux();
        c.disks.push(c.disks[0].clone());
        assert!(check(&c, &host()).unwrap_err().1.contains("disk0"));
        let physical = |id: &str, by_id: &str| VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Sata,
            source: VmDiskSource::Physical {
                disk_id: id.into(),
                by_id: by_id.into(),
                model: "WD Blue".into(),
                serial: "W1".into(),
                size_bytes: 1000 * GIB,
            },
        };
        let mut c = linux();
        c.disks.push(physical("wwn-0x5", "/dev/disk/by-id/wwn-0x5"));
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("Games"))
        );
        c.disks[1] = physical("wwn-0x6", "/dev/disk/by-id/wwn-0x6");
        assert_eq!(code(&c, &host()), "disk-unavailable");
        c.disks[1] = physical("wwn-0x5", "/dev/disk/by-id/ata-moved");
        assert_eq!(code(&c, &host()), "plan-stale");
        let mut h = host();
        h.disks[0].used_by = vec!["gaming".into()];
        c.disks[1] = physical("wwn-0x5", "/dev/disk/by-id/wwn-0x5");
        assert!(check(&c, &h).unwrap_err().1.contains("gaming"));
    }

    #[test]
    fn windows_warnings() {
        let mut c = preset(VmOs::Windows11, "win", "tank", "", &[]);
        c.tpm = false;
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("TPM"))
        );
        let mut c = preset(VmOs::Windows11, "win", "tank", "", &[]);
        c.disks[0].bus = VmDiskBus::Virtio;
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("virtio drivers"))
        );
    }

    #[test]
    fn networks() {
        let nic = |mode| VmNetwork {
            mode,
            mac: String::new(),
            model: VmNicModel::Virtio,
        };
        let mut c = linux();
        c.networks.push(nic(VmNetworkMode::Lan {
            interface: "wlan0".into(),
        }));
        assert_eq!(code(&c, &host()), "interface-unsuitable");
        c.networks[1] = nic(VmNetworkMode::Lan {
            interface: "enp3s0".into(),
        });
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("cannot reach it"))
        );
        c.networks[1] = nic(VmNetworkMode::Bridge {
            bridge: "br9".into(),
        });
        assert_eq!(code(&c, &host()), "interface-not-found");
        c.networks[1] = nic(VmNetworkMode::Bridge {
            bridge: "br0".into(),
        });
        assert!(check(&c, &host()).is_ok());
        c.networks[0].mac = "52:54:00:00:00:01".into();
        c.networks[1].mac = "52:54:00:00:00:01".into();
        assert_eq!(code(&c, &host()), "mac-taken");
        c.networks[1].mac = "52:54:00:00:00:0G".into();
        assert_eq!(code(&c, &host()), "request-invalid");
    }

    #[test]
    fn library_usb_folders_autostart_backups() {
        let mut c = linux();
        c.cdroms[0].iso = "other.iso".into();
        assert_eq!(code(&c, &host()), "iso-not-found");
        let mut c = linux();
        let usb = VmUsb {
            vendor_id: "046d".into(),
            product_id: "c52b".into(),
            name: "Receiver".into(),
            serial: String::new(),
            port: String::new(),
        };
        c.usb = vec![usb.clone(), usb];
        assert!(check(&c, &host()).unwrap_err().1.contains("twice"));
        let mut c = linux();
        c.shared_folders = vec![VmSharedFolder {
            share: "media".into(),
            tag: "media".into(),
            read_only: true,
        }];
        assert!(check(&c, &host()).is_ok());
        c.shared_folders[0].share = "nope".into();
        assert_eq!(code(&c, &host()), "share-not-found");
        c.shared_folders[0].share = "archive".into();
        assert!(check(&c, &host()).is_ok());
        c.shared_folders[0].read_only = false;
        assert_eq!(code(&c, &host()), "read-only");
        let mut c = linux();
        c.template = true;
        c.autostart.enabled = true;
        assert!(check(&c, &host()).unwrap_err().1.contains("templates"));
        let mut c = linux();
        c.backup_schedule = Some(VmBackupSchedule {
            frequency: VmBackupFrequency::Daily,
            hour: 3,
            weekday: 0,
            pool: "tank".into(),
            keep: 7,
        });
        assert!(
            check(&c, &host())
                .unwrap()
                .iter()
                .any(|w| w.contains("own pool"))
        );
        c.backup_schedule.as_mut().unwrap().keep = 0;
        assert_eq!(code(&c, &host()), "request-invalid");
        // Empty render node suffix is rejected; numbered suffix passes.
        let mut c = linux();
        c.graphics.accel3d = true;
        c.graphics.render_node = "/dev/dri/renderD".into();
        assert_eq!(code(&c, &host()), "request-invalid");
        c.graphics.render_node = "/dev/dri/renderD128".into();
        assert!(check(&c, &host()).is_ok());
    }
}
