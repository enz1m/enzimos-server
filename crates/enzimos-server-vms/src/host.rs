//! What the host offers VMs, read from `/proc` and `/sys` under a root
//! directory (`/` in production, a fixture tree in tests).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use enzimos_server_protocol::{
    HostCpu, HostInterface, IommuGroup, PciDevice, PciKind, SriovVfConfig, UsbDevice,
};

pub(crate) fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

pub(crate) fn entries(dir: impl AsRef<Path>) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

pub(crate) fn link_name(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_link(path)
        .ok()
        .and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// The host's virtualization support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kvm {
    pub available: bool,
    pub problem: Option<String>,
    /// `intel`, `amd` or empty.
    pub vendor: String,
    pub model: String,
}

/// Whether VMs can run with hardware acceleration, and why not.
pub fn kvm(root: &Path) -> Kvm {
    let cpuinfo = read(root.join("proc/cpuinfo")).unwrap_or_default();
    let field = |name: &str| {
        cpuinfo
            .lines()
            .find(|l| l.split(':').next().is_some_and(|k| k.trim() == name))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default()
    };
    let flags: Vec<String> = field("flags")
        .split_whitespace()
        .map(String::from)
        .collect();
    let vendor = match field("vendor_id").as_str() {
        "GenuineIntel" => "intel",
        "AuthenticAMD" => "amd",
        _ => "",
    }
    .to_owned();
    let model = field("model name");
    let hardware = flags.iter().any(|f| f == "vmx" || f == "svm");
    let device = root.join("dev/kvm").exists();
    let problem = if device {
        None
    } else if hardware {
        Some(format!(
            "The processor supports virtualization, but it is turned off. Turn on {} in the server's firmware settings, then restart.",
            if vendor == "amd" {
                "SVM (AMD-V)"
            } else {
                "Intel VT-x (Virtualization Technology)"
            }
        ))
    } else {
        Some(
            "This processor cannot run virtual machines: it has no hardware virtualization (Intel VT-x or AMD-V). If the server is itself a virtual machine, turn on nested virtualization on its host."
                .to_owned(),
        )
    };
    Kvm {
        available: device,
        problem,
        vendor,
        model,
    }
}

/// IOMMU groups, or why there are none.
pub fn iommu_groups(root: &Path, vendor: &str) -> Result<Vec<IommuGroup>, String> {
    let dir = root.join("sys/kernel/iommu_groups");
    let mut groups: Vec<IommuGroup> = entries(&dir)
        .into_iter()
        .filter_map(|g| {
            let id = g.parse().ok()?;
            Some(IommuGroup {
                id,
                devices: entries(dir.join(&g).join("devices")),
            })
        })
        .collect();
    groups.sort_by_key(|g| g.id);
    if groups.is_empty() {
        // The firmware offers it, but this start did not ask the kernel for it.
        if root.join("sys/firmware/acpi/tables/DMAR").exists() && vendor != "amd" {
            return Err(
                "The IOMMU is off, so PCI devices cannot be given to VMs. Turn on \u{201c}Let VMs use this server\u{2019}s hardware directly\u{201d} under System devices, then restart."
                    .into(),
            );
        }
        return Err(format!(
            "The IOMMU is off, so PCI devices cannot be given to VMs. Turn on {} in the server's firmware settings, then restart.",
            if vendor == "amd" {
                "AMD-Vi (IOMMU)"
            } else {
                "Intel VT-d"
            }
        ));
    }
    Ok(groups)
}

/// Online CPUs with their core and socket, for pinning.
pub fn cpus(root: &Path) -> Vec<HostCpu> {
    let dir = root.join("sys/devices/system/cpu");
    let mut out: Vec<HostCpu> = entries(&dir)
        .into_iter()
        .filter_map(|name| {
            let id: u32 = name.strip_prefix("cpu")?.parse().ok()?;
            let base = dir.join(&name);
            let topology = |f: &str| {
                read(base.join("topology").join(f))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0)
            };
            // cpu0 often has no `online` file: it cannot go offline.
            let online = read(base.join("online")).is_none_or(|v| v == "1");
            Some(HostCpu {
                id,
                core: topology("core_id"),
                socket: topology("physical_package_id"),
                online,
            })
        })
        .collect();
    out.sort_by_key(|c| c.id);
    out
}

/// Figures from `/proc/meminfo`, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub hugepage_size: u64,
    pub hugepages_total: u64,
    pub hugepages_free: u64,
}

pub fn memory(root: &Path) -> Memory {
    let text = read(root.join("proc/meminfo")).unwrap_or_default();
    let value = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    Memory {
        total: value("MemTotal") * 1024,
        available: value("MemAvailable") * 1024,
        hugepage_size: value("Hugepagesize") * 1024,
        hugepages_total: value("HugePages_Total"),
        hugepages_free: value("HugePages_Free"),
    }
}

/// Vendor and device names from `pci.ids` (the hwdata package).
#[derive(Debug, Default)]
pub struct PciNames {
    vendors: BTreeMap<String, String>,
    devices: BTreeMap<(String, String), String>,
}

impl PciNames {
    pub fn parse(text: &str) -> Self {
        let mut names = PciNames::default();
        let mut vendor = String::new();
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            // The class list at the end uses `C xx`; device names end there.
            if line.starts_with("C ") {
                break;
            }
            if let Some(rest) = line.strip_prefix('\t') {
                if rest.starts_with('\t') {
                    continue; // subsystems
                }
                if let Some((id, name)) = rest.split_once("  ") {
                    names
                        .devices
                        .insert((vendor.clone(), id.to_owned()), name.trim().to_owned());
                }
            } else if let Some((id, name)) = line.split_once("  ") {
                vendor = id.to_owned();
                names.vendors.insert(vendor.clone(), name.trim().to_owned());
            }
        }
        names
    }

    pub fn load(root: &Path) -> Self {
        read(root.join("usr/share/hwdata/pci.ids"))
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn vendor(&self, id: &str) -> String {
        self.vendors
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    }

    pub fn device(&self, vendor: &str, id: &str) -> String {
        self.devices
            .get(&(vendor.to_owned(), id.to_owned()))
            .cloned()
            .unwrap_or_else(|| format!("{vendor}:{id}"))
    }
}

fn hex_id(value: Option<String>) -> String {
    value
        .unwrap_or_default()
        .trim_start_matches("0x")
        .to_ascii_lowercase()
}

/// What tells a PCI device from others, also after its address changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PciIdentity {
    pub vendor_id: String,
    pub device_id: String,
    pub path: String,
    pub serial: String,
}

/// The device now at `address`. A path that can't be followed is empty, and
/// matches nothing.
pub fn pci_identity(root: &Path, address: &str) -> PciIdentity {
    let base = root.join("sys/bus/pci/devices").join(address);
    PciIdentity {
        vendor_id: hex_id(read(base.join("vendor"))),
        device_id: hex_id(read(base.join("device"))),
        path: std::fs::canonicalize(&base)
            .ok()
            .and_then(|real| slot_path(&real))
            .unwrap_or_default(),
        serial: entries(base.join("nvme"))
            .first()
            .and_then(|n| read(base.join("nvme").join(n).join("serial")))
            .unwrap_or_default(),
    }
}

/// `pci0000:00/1b.4/00.0` of `/sys/devices/pci0000:00/0000:00:1b.4/0000:04:00.0`.
fn slot_path(real: &Path) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for c in real.components() {
        let c = c.as_os_str().to_str()?;
        let root = c.strip_prefix("pci").map(|bus| format!("{bus}:00.0"));
        if root.is_some_and(|a| crate::names::valid_pci_address(&a)) {
            out.push(c.to_owned());
            continue;
        }
        if !out.is_empty() {
            if !crate::names::valid_pci_address(c) {
                return None;
            }
            out.push(c.rsplit_once(':')?.1.to_owned());
        }
    }
    (out.len() > 1).then(|| out.join("/"))
}

/// Addresses of the NVMe drives, those of VMs included.
pub fn pci_drives(root: &Path) -> Vec<String> {
    let dir = root.join("sys/bus/pci/devices");
    entries(&dir)
        .into_iter()
        .filter(|a| read(dir.join(a).join("class")).is_some_and(|c| c.trim().starts_with("0x0108")))
        .collect()
}

/// The device's kind from its PCI class code (`0x030000`).
pub fn pci_kind(class: &str) -> PciKind {
    let class = class.trim_start_matches("0x");
    match class.get(0..2) {
        Some("03") => PciKind::Gpu,
        Some("01") => PciKind::Storage,
        Some("02") => PciKind::Network,
        Some("06") => PciKind::Bridge,
        Some("04") if class.get(2..4) == Some("03") => PciKind::Audio,
        Some("0c") if class.get(2..4) == Some("03") => PciKind::Usb,
        _ => PciKind::Other,
    }
}

/// Facts that tell which devices the host itself needs.
#[derive(Debug, Clone, Default)]
pub struct HostUses {
    /// Block device names of the system disk (`nvme0n1`, `sda`).
    pub system_disks: Vec<String>,
    /// Block device names of the other disks the server uses (in a pool,
    /// mounted, or held by a layer above), each with a text naming it and its use.
    pub used_disks: Vec<(String, String)>,
    /// Physical interfaces the server is reached through: those carrying
    /// its addresses and the ports below any bridge, bond or VLAN that does.
    pub uplinks: Vec<String>,
}

/// The interfaces below `iface`: bridge ports, bond members and the lower
/// devices of VLANs and macvlans, recursively, with `iface` itself.
pub fn lower_devices(root: &Path, iface: &str) -> Vec<String> {
    let net = root.join("sys/class/net");
    let mut out: Vec<String> = Vec::new();
    let mut queue = vec![iface.to_owned()];
    while let Some(name) = queue.pop() {
        if out.contains(&name) || !crate::names::valid_iface(&name) {
            continue;
        }
        let base = net.join(&name);
        for port in entries(base.join("brif")) {
            queue.push(port);
        }
        for e in entries(&base) {
            if let Some(lower) = e.strip_prefix("lower_") {
                queue.push(lower.to_owned());
            }
        }
        if let Some(slaves) = read(base.join("bonding/slaves")) {
            queue.extend(slaves.split_whitespace().map(String::from));
        }
        out.push(name);
    }
    out
}

/// The PCI addresses on the way to a disk (`sda`), its controller included.
pub fn disk_controllers(root: &Path, disk: &str) -> Result<BTreeSet<String>, String> {
    let block = root.join("sys/block").join(disk);
    let path = std::fs::canonicalize(&block).map_err(|e| format!("{}: {e}", block.display()))?;
    let device = path.join("device");
    if !path.starts_with(root.join("sys/devices/virtual")) {
        std::fs::symlink_metadata(&device).map_err(|e| format!("{}: {e}", device.display()))?;
    }
    pci_addresses_of(&device)
}

/// The PCI addresses on the way to a sysfs device path; nothing for
/// a virtual device without one, an error when it cannot be resolved.
/// An NVMe drive that supports several controllers sits below its subsystem,
/// not below a PCI device: the chains of all its controllers count.
fn pci_addresses_of(path: &Path) -> Result<BTreeSet<String>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
        Ok(_) => {}
    }
    let resolve = |p: &Path| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
    let real = resolve(path)?;
    let mut devices = vec![real.clone()];
    if real.parent().and_then(Path::file_name) == Some("nvme-subsystem".as_ref()) {
        devices = entries(&real)
            .iter()
            .filter(|name| {
                name.strip_prefix("nvme")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
            .map(|name| resolve(&real.join(name)))
            .collect::<Result<_, _>>()?;
        if devices.is_empty() {
            return Err(format!("{}: no controller found", real.display()));
        }
    }
    Ok(devices
        .iter()
        .flat_map(|d| d.components())
        .filter_map(|c| {
            let s = c.as_os_str().to_string_lossy();
            crate::names::valid_pci_address(&s).then(|| s.into_owned())
        })
        .collect::<BTreeSet<_>>())
}

/// Docker's own bridges: `docker0` and `br-` with a 12-digit network id.
pub fn docker_bridge(name: &str) -> bool {
    name == "docker0"
        || name
            .strip_prefix("br-")
            .is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The network interfaces behind a USB device (`1-4`): a USB network
/// adapter. An interface whose device cannot be traced counts as behind it.
pub fn usb_interfaces(root: &Path, port: &str) -> Vec<String> {
    entries(root.join("sys/class/net"))
        .into_iter()
        .filter(|iface| {
            let device = root.join("sys/class/net").join(iface).join("device");
            if std::fs::symlink_metadata(&device).is_err() {
                return false; // virtual: no device at all
            }
            std::fs::canonicalize(&device)
                .map_or(true, |p| p.components().any(|c| c.as_os_str() == port))
        })
        .collect()
}

/// Interfaces NetworkManager is bringing up or has up, from
/// `nmcli -t -f DEVICE,STATE device`: the host's, even before they have an
/// address.
pub fn nm_active(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(_, state)| {
            !matches!(
                state.trim(),
                "disconnected" | "unavailable" | "unmanaged" | ""
            )
        })
        .map(|(dev, _)| dev.replace("\\:", ":"))
        .filter(|dev| dev != "lo")
        .collect()
}

/// Every PCI device, with what the host uses it for; an error when a device
/// the host needs cannot be traced to its controllers.
pub fn pci_devices(
    root: &Path,
    uses: &HostUses,
    names: &PciNames,
) -> Result<Vec<PciDevice>, String> {
    let dir = root.join("sys/bus/pci/devices");
    // Controllers on the path to a disk or interface the host needs.
    let mut needed: BTreeMap<String, String> = BTreeMap::new();
    for disk in &uses.system_disks {
        for a in disk_controllers(root, disk)? {
            needed.insert(a, format!("holds the system disk ({disk})"));
        }
    }
    // A controller can hold many disks: all of them are named.
    let mut storage: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (disk, what) in &uses.used_disks {
        for a in disk_controllers(root, disk)? {
            storage.entry(a).or_default().push(what);
        }
    }
    for (a, disks) in storage {
        needed
            .entry(a)
            .or_insert_with(|| format!("holds storage ({})", disks.join(", ")));
    }
    for uplink in &uses.uplinks {
        for iface in lower_devices(root, uplink) {
            for a in pci_addresses_of(&root.join("sys/class/net").join(&iface).join("device"))? {
                needed.insert(a, format!("carries the server's network ({iface})"));
            }
        }
    }
    Ok(entries(&dir)
        .into_iter()
        .filter(|a| crate::names::valid_pci_address(a))
        .map(|address| {
            let base = dir.join(&address);
            let PciIdentity {
                vendor_id,
                device_id,
                path,
                serial,
            } = pci_identity(root, &address);
            let kind = pci_kind(&read(base.join("class")).unwrap_or_default());
            let mut host_use = needed.get(&address).cloned();
            // Bridges on the path to a needed device are shared by design.
            if kind == PciKind::Bridge {
                host_use = None;
            }
            let boot_vga = read(base.join("boot_vga")).as_deref() == Some("1");
            if host_use.is_none() && boot_vga {
                host_use = Some("shows the server's own screen".into());
            }
            let physfn =
                link_name(base.join("physfn")).filter(|a| crate::names::valid_pci_address(a));
            PciDevice {
                vendor: names.vendor(&vendor_id),
                name: names.device(&vendor_id, &device_id),
                vendor_id,
                device_id,
                kind,
                path,
                serial,
                driver: link_name(base.join("driver")).unwrap_or_default(),
                iommu_group: link_name(base.join("iommu_group")).and_then(|g| g.parse().ok()),
                host_use,
                used_by: Vec::new(),
                boot_vga,
                physfn,
                sharing: None,
                address,
            }
        })
        .collect())
}

/// Populates `sharing` (Intel SR-IOV, Intel GVT-g, NVIDIA vGPU, AMD MxGPU)
/// on every physical GPU in `devices`.
pub fn attach_gpu_sharing(
    root: &Path,
    devices: &mut [PciDevice],
    configured_sriov: &[SriovVfConfig],
) {
    let mut vf_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for d in devices.iter() {
        if let Some(pf) = &d.physfn {
            vf_map
                .entry(pf.clone())
                .or_default()
                .push(d.address.clone());
        }
    }
    for vfs in vf_map.values_mut() {
        vfs.sort();
    }
    for d in devices.iter_mut() {
        d.sharing = crate::gpu::detect_gpu_sharing(root, d, configured_sriov, &vf_map);
    }
}

/// USB devices, without hubs.
pub fn usb_devices(root: &Path) -> Vec<UsbDevice> {
    let dir = root.join("sys/bus/usb/devices");
    entries(&dir)
        .into_iter()
        // Interfaces are `1-4:1.0`; root hubs are `usb1`.
        .filter(|n| !n.contains(':') && !n.starts_with("usb"))
        .filter_map(|port| {
            let base = dir.join(&port);
            if read(base.join("bDeviceClass")).as_deref() == Some("09") {
                return None;
            }
            let vendor_id = hex_id(read(base.join("idVendor")));
            let product_id = hex_id(read(base.join("idProduct")));
            if vendor_id.is_empty() {
                return None;
            }
            let name = [read(base.join("manufacturer")), read(base.join("product"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            let serial = read(base.join("serial")).unwrap_or_default();
            let bus = read(base.join("busnum"))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let device = read(base.join("devnum"))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let speed = read(base.join("speed")).unwrap_or_default();
            let driver = link_name(base.join("driver")).unwrap_or_default();
            Some(UsbDevice {
                name: if name.is_empty() {
                    format!("{vendor_id}:{product_id}")
                } else {
                    name
                },
                vendor_id,
                product_id,
                port,
                serial,
                bus,
                device,
                speed,
                driver,
                host_use: None,
                used_by: Vec::new(),
                live_vm: None,
            })
        })
        .collect()
}

/// Block devices behind a USB device (`1-4`): a USB drive or a disk in a USB
/// enclosure.
pub fn usb_disks(root: &Path, port: &str) -> std::io::Result<Vec<String>> {
    let mut disks = Vec::new();
    for entry in std::fs::read_dir(root.join("sys/block"))? {
        let entry = entry?;
        let path = std::fs::canonicalize(entry.path())?;
        if path.starts_with(root.join("sys/devices/virtual")) {
            continue;
        }
        let device = std::fs::canonicalize(path.join("device"))?;
        if device.components().any(|c| c.as_os_str() == port) {
            disks.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(disks)
}

/// The interface with the default IPv4 route, from `/proc/net/route`.
pub fn default_route(root: &Path) -> Option<String> {
    let text = read(root.join("proc/net/route"))?;
    text.lines().skip(1).find_map(|l| {
        let mut f = l.split_whitespace();
        let (iface, dest) = (f.next()?, f.next()?);
        (dest == "00000000").then(|| iface.to_owned())
    })
}

/// Physical interfaces and bridges VMs can attach to.
pub fn interfaces(root: &Path) -> Vec<HostInterface> {
    let dir = root.join("sys/class/net");
    let uplink = default_route(root);
    entries(&dir)
        .into_iter()
        .filter_map(|name| {
            let base: PathBuf = dir.join(&name);
            let kind = if base.join("bridge").exists() {
                "bridge"
            } else if base.join("wireless").exists() || base.join("phy80211").exists() {
                "wifi"
            } else if base.join("device").exists() {
                "ethernet"
            } else {
                return None; // loopback, VM taps, docker bridges are virtual
            };
            // Bridges libvirt and Docker make for themselves are not uplinks.
            if kind == "bridge" && (name.starts_with("virbr") || docker_bridge(&name)) {
                return None;
            }
            Some(HostInterface {
                up: read(base.join("operstate")).as_deref() == Some("up"),
                default_route: uplink.as_deref() == Some(name.as_str()),
                kind: kind.into(),
                name,
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod fixture {
    //! A small sysfs and procfs tree.
    use std::os::unix::fs::symlink;
    use std::path::Path;

    pub fn write(root: &Path, path: &str, contents: &str) {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, contents).unwrap();
    }

    pub fn link(root: &Path, path: &str, target: &str) {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        symlink(target, p).unwrap();
    }

    /// An Intel desktop: NVMe system disk at 01:00.0, a GPU with its audio at
    /// 02:00.0/.1 in group 12, a NIC at 03:00.0 sharing group 13 with a SATA
    /// controller, the iGPU showing the console at 00:02.0.
    pub fn desktop(root: &Path) {
        write(
            root,
            "proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Intel(R) Core(TM) i5-12400\nflags\t\t: fpu vme vmx sse\n\n",
        );
        write(root, "dev/kvm", "");
        write(
            root,
            "proc/meminfo",
            "MemTotal:       32768000 kB\nMemAvailable:   20000000 kB\nHugePages_Total:       0\nHugePages_Free:        0\nHugepagesize:       2048 kB\n",
        );
        write(
            root,
            "proc/net/route",
            "Iface\tDestination\tGateway\nenp3s0\t00000000\t0102A8C0\nenp3s0\t0002A8C0\t00000000\n",
        );
        let dev = |root: &Path,
                   addr: &str,
                   vendor: &str,
                   device: &str,
                   class: &str,
                   driver: &str,
                   group: u32| {
            let base = format!("sys/devices/pci0000:00/{addr}");
            write(root, &format!("{base}/vendor"), &format!("0x{vendor}\n"));
            write(root, &format!("{base}/device"), &format!("0x{device}\n"));
            write(root, &format!("{base}/class"), &format!("0x{class}\n"));
            link(
                root,
                &format!("{base}/driver"),
                &format!("../../../bus/pci/drivers/{driver}"),
            );
            link(
                root,
                &format!("{base}/iommu_group"),
                &format!("../../../kernel/iommu_groups/{group}"),
            );
            link(
                root,
                &format!("sys/bus/pci/devices/{addr}"),
                &format!("../../../devices/pci0000:00/{addr}"),
            );
            link(
                root,
                &format!("sys/kernel/iommu_groups/{group}/devices/{addr}"),
                &format!("../../../../devices/pci0000:00/{addr}"),
            );
        };
        dev(root, "0000:00:02.0", "8086", "4692", "030000", "i915", 0);
        write(root, "sys/devices/pci0000:00/0000:00:02.0/boot_vga", "1\n");
        dev(
            root,
            "0000:00:1c.0",
            "8086",
            "7ab8",
            "060400",
            "pcieport",
            11,
        );
        dev(root, "0000:01:00.0", "144d", "a80a", "010802", "nvme", 11);
        dev(root, "0000:02:00.0", "10de", "2504", "030000", "nvidia", 12);
        dev(
            root,
            "0000:02:00.1",
            "10de",
            "228e",
            "040300",
            "snd_hda_intel",
            12,
        );
        dev(root, "0000:03:00.0", "8086", "15f3", "020000", "igc", 13);
        dev(root, "0000:04:00.0", "1b21", "1166", "010601", "ahci", 13);
        dev(
            root,
            "0000:05:00.0",
            "1912",
            "0015",
            "0c0330",
            "xhci_hcd",
            14,
        );
        link(
            root,
            "sys/block/nvme0n1/device",
            "../../devices/pci0000:00/0000:00:1c.0/0000:01:00.0/nvme/nvme0",
        );
        std::fs::create_dir_all(
            root.join("sys/devices/pci0000:00/0000:00:1c.0/0000:01:00.0/nvme/nvme0"),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("sys/devices/pci0000:00/0000:03:00.0/net/enp3s0"))
            .unwrap();
        link(
            root,
            "sys/class/net/enp3s0/device",
            "../../../devices/pci0000:00/0000:03:00.0",
        );
        write(root, "sys/class/net/enp3s0/operstate", "up\n");
        write(root, "sys/class/net/br0/bridge/forward_delay", "0\n");
        write(root, "sys/class/net/br0/operstate", "up\n");
        // The server is reached through br0, whose port is the I225 NIC.
        write(root, "sys/class/net/br0/brif/enp3s0", "");
        write(root, "sys/class/net/virbr0/bridge/forward_delay", "0\n");
        write(root, "sys/class/net/wlan0/wireless/x", "");
        link(
            root,
            "sys/class/net/wlan0/device",
            "../../../devices/pci0000:00/0000:05:00.0",
        );
        write(root, "sys/class/net/lo/operstate", "unknown\n");
        for (cpu, core) in [(0, 0), (1, 1), (2, 0), (3, 1)] {
            write(
                root,
                &format!("sys/devices/system/cpu/cpu{cpu}/topology/core_id"),
                &format!("{core}\n"),
            );
            write(
                root,
                &format!("sys/devices/system/cpu/cpu{cpu}/topology/physical_package_id"),
                "0\n",
            );
        }
        write(root, "sys/devices/system/cpu/cpu3/online", "0\n");
        write(root, "sys/bus/usb/devices/usb1/bDeviceClass", "09\n");
        write(root, "sys/bus/usb/devices/1-4/idVendor", "046d\n");
        write(root, "sys/bus/usb/devices/1-4/idProduct", "c52b\n");
        write(root, "sys/bus/usb/devices/1-4/manufacturer", "Logitech\n");
        write(root, "sys/bus/usb/devices/1-4/product", "USB Receiver\n");
        write(root, "sys/bus/usb/devices/1-4:1.0/bInterfaceClass", "03\n");
        write(root, "sys/bus/usb/devices/1-1/idVendor", "05e3\n");
        write(root, "sys/bus/usb/devices/1-1/idProduct", "0610\n");
        write(root, "sys/bus/usb/devices/1-1/bDeviceClass", "09\n");
        write(
            root,
            "usr/share/hwdata/pci.ids",
            "# pci.ids\n10de  NVIDIA Corporation\n\t2504  GA106 [GeForce RTX 3060 Lite Hash Rate]\n\t\t1462 3976  sub\n\t228e  GA106 High Definition Audio Controller\n8086  Intel Corporation\n\t15f3  Ethernet Controller I225-V\nC 00  Unclassified device\n",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fixture::desktop(dir.path());
        dir
    }

    #[test]
    fn an_untraceable_device_the_host_needs_fails_closed() {
        let dir = tree();
        let root = dir.path();
        // An uplink whose device link points nowhere.
        std::fs::create_dir_all(root.join("sys/class/net/eno9")).unwrap();
        std::os::unix::fs::symlink(
            "../../../devices/missing",
            root.join("sys/class/net/eno9/device"),
        )
        .unwrap();
        let uses = HostUses {
            system_disks: vec![],
            used_disks: vec![],
            uplinks: vec!["eno9".into()],
        };
        assert!(pci_devices(root, &uses, &PciNames::load(root)).is_err());
        // A virtual interface without a device is fine.
        let uses = HostUses {
            system_disks: vec![],
            used_disks: vec![],
            uplinks: vec!["lo".into()],
        };
        assert!(pci_devices(root, &uses, &PciNames::load(root)).is_ok());
    }

    #[test]
    fn a_drive_below_its_nvme_subsystem_is_traced_to_its_controllers() {
        let dir = tree();
        let sys = dir.path().join("sys");
        let subsystem = sys.join("devices/virtual/nvme-subsystem/nvme-subsys0");
        std::fs::create_dir_all(&subsystem).unwrap();
        let device = sys.join("block/nvme0n1/device");
        std::fs::remove_file(&device).unwrap();
        std::os::unix::fs::symlink(&subsystem, &device).unwrap();
        assert!(pci_addresses_of(&device).is_err());
        std::os::unix::fs::symlink(
            sys.join("devices/pci0000:00/0000:00:1c.0/0000:01:00.0/nvme/nvme0"),
            subsystem.join("nvme0"),
        )
        .unwrap();
        assert!(pci_addresses_of(&device).unwrap().contains("0000:01:00.0"));
    }

    #[test]
    fn pci_devices_know_what_the_host_needs() {
        let dir = tree();
        let uses = HostUses {
            system_disks: vec!["nvme0n1".into()],
            used_disks: vec![],
            uplinks: vec!["br0".into()],
        };
        let names = PciNames::load(dir.path());
        let devices = pci_devices(dir.path(), &uses, &names).unwrap();
        let get = |a: &str| devices.iter().find(|d| d.address == a).unwrap();
        assert_eq!(
            get("0000:02:00.0").name,
            "GA106 [GeForce RTX 3060 Lite Hash Rate]"
        );
        assert_eq!(get("0000:02:00.0").vendor, "NVIDIA Corporation");
        assert_eq!(get("0000:02:00.0").kind, PciKind::Gpu);
        assert_eq!(get("0000:02:00.1").kind, PciKind::Audio);
        assert_eq!(get("0000:02:00.0").iommu_group, Some(12));
        assert_eq!(get("0000:02:00.0").host_use, None);
        assert!(
            get("0000:01:00.0")
                .host_use
                .as_deref()
                .unwrap()
                .contains("system disk")
        );
        assert!(
            get("0000:03:00.0")
                .host_use
                .as_deref()
                .unwrap()
                .contains("network")
        );
        assert!(
            get("0000:00:02.0")
                .host_use
                .as_deref()
                .unwrap()
                .contains("screen")
        );
        assert_eq!(get("0000:00:1c.0").host_use, None, "bridges are shared");
        assert_eq!(get("0000:05:00.0").kind, PciKind::Usb);
        assert_eq!(
            get("0000:04:00.0").name,
            "1b21:1166",
            "unknown names fall back to ids"
        );
    }

    #[test]
    fn usb_drives_are_recognised_and_bridges_expand_to_their_ports() {
        let dir = tree();
        let root = dir.path();
        std::fs::create_dir_all(
            root.join("sys/bus/usb/devices/1-4/1-4:1.0/host6/target6:0:0/6:0:0:0"),
        )
        .unwrap();
        fixture::link(
            root,
            "sys/block/sdb/device",
            "../../bus/usb/devices/1-4/1-4:1.0/host6/target6:0:0/6:0:0:0",
        );
        assert_eq!(usb_disks(root, "1-4").unwrap(), ["sdb"]);
        assert!(usb_disks(root, "1-1").unwrap().is_empty());
        fixture::link(root, "sys/block/sdc/device", "../../devices/gone");
        assert!(usb_disks(root, "1-4").is_err());
        assert!(disk_controllers(root, "sdc").is_err());
        // A USB network adapter carrying the server's network.
        std::fs::create_dir_all(root.join("sys/bus/usb/devices/2-1/2-1:1.0/net/enx001122"))
            .unwrap();
        std::fs::create_dir_all(root.join("sys/class/net/enx001122")).unwrap();
        fixture::link(
            root,
            "sys/class/net/enx001122/device",
            "../../../bus/usb/devices/2-1/2-1:1.0",
        );
        assert_eq!(usb_interfaces(root, "2-1"), ["enx001122"]);
        assert!(usb_interfaces(root, "1-4").is_empty());
        // One whose device link leads nowhere is taken to be behind any port.
        std::fs::create_dir_all(root.join("sys/class/net/enx999")).unwrap();
        std::os::unix::fs::symlink(
            "../../../devices/gone",
            root.join("sys/class/net/enx999/device"),
        )
        .unwrap();
        assert!(usb_interfaces(root, "1-4").contains(&"enx999".to_owned()));
        let lower = lower_devices(root, "br0");
        assert!(
            lower.contains(&"br0".to_owned()) && lower.contains(&"enp3s0".to_owned()),
            "{lower:?}"
        );
    }
}
