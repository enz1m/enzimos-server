//! The libvirt domain for a VM configuration.
//!
//! The server regenerates and redefines the domain before every start, so
//! libvirt's copy always matches the stored configuration. Firmware
//! variables and TPM state live in the VM's dataset (see `layout`), not
//! under `/var/lib/libvirt`, so snapshots and backups include them and a
//! return to a system restore point never rolls them back.

use std::fmt::Write;

use enzimos_server_protocol::{
    VmConfig, VmDiskBus, VmDiskSource, VmFirmware, VmImageFormat, VmNetworkMode, VmNicModel, VmOs,
};

use crate::{igd, layout::VmPaths};

/// OVMF images from Arch's edk2-ovmf.
pub const OVMF_CODE: &str = "/usr/share/edk2/x64/OVMF_CODE.4m.fd";
pub const OVMF_CODE_SECURE: &str = "/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd";
pub const OVMF_VARS: &str = "/usr/share/edk2/x64/OVMF_VARS.4m.fd";
/// The libvirt network VMs use for NAT.
pub const NAT_NETWORK: &str = "enzimos-nat";
/// The NAT network's bridge, named so it is recognisable in `ip link`.
pub const NAT_BRIDGE: &str = "virbr-enzim";
/// Our metadata namespace in the domain XML.
pub const METADATA_NS: &str = "https://enzim.dev/xmlns/vm/1";

const QEMU_NS: &str = "http://libvirt.org/schemas/domain/qemu/1.0";

/// Escapes text and attribute values.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("&apos;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// What the domain needs besides the configuration.
#[derive(Debug, Clone)]
pub struct Inputs<'a> {
    pub paths: &'a VmPaths,
    /// Where library ISOs are (`layout::LIBRARY_PATH`).
    pub library: &'a str,
    /// Share name to its directory on the server.
    pub share_paths: &'a [(String, String)],
    /// Resolved host DRM render node for 3D acceleration (e.g. `/dev/dri/renderD128`).
    pub render_node: Option<&'a str>,
    /// Optional resolved `(bus, device)` per `c.usb` entry index when
    /// disambiguating identical VID:PID devices by serial or port.
    pub usb_resolved: &'a [Option<(u32, u32)>],
    /// Which of the VM's PCI devices are drives it can start from.
    pub pci_drives: &'a [String],
    /// `x-igd-gms` for the server's built-in graphics, when it needs one.
    pub igd_gms: Option<u32>,
}

/// How the domain refers to the built-in graphics.
const IGD_ALIAS: &str = "ua-igd";

fn target_name(prefix: &str, index: usize) -> String {
    // vda..vdz, then vdaa..: enough for every limit we allow.
    let mut n = index;
    let mut letters = String::new();
    loop {
        letters.insert(0, (b'a' + (n % 26) as u8) as char);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    format!("{prefix}{letters}")
}

fn pci_address_attrs(address: &str) -> String {
    // 0000:02:00.1
    let (domain, rest) = address.split_at(4);
    let bus = &rest[1..3];
    let slot = &rest[4..6];
    let function = &rest[7..8];
    format!("domain='0x{domain}' bus='0x{bus}' slot='0x{slot}' function='0x{function}'")
}

/// Whether the VM has a screen in the dashboard. One with the server's
/// built-in graphics has none: a second display would take the picture from
/// the monitor.
pub fn dashboard_screen(c: &VmConfig) -> bool {
    c.graphics.rescue_screen || !c.pci.iter().any(|d| igd::is_igd(&d.vendor_id, &d.address))
}

/// The complete `<domain>` document.
pub fn render(c: &VmConfig, inputs: &Inputs<'_>) -> String {
    let p = inputs.paths;
    let mut x = String::new();
    let vcpus = crate::validate::vcpus(c);
    let windows = c.os == VmOs::Windows11;
    let uefi = c.firmware != VmFirmware::Bios;
    let secure = c.firmware == VmFirmware::UefiSecureBoot;
    let shared_memory = !c.shared_folders.is_empty() || (c.graphics.accel3d && c.graphics.vulkan);
    let _ = writeln!(
        x,
        "<domain type='kvm' xmlns:enzim='{METADATA_NS}' xmlns:qemu='{QEMU_NS}'>"
    );
    let _ = writeln!(x, "  <name>{}</name>", esc(&c.name));
    let _ = writeln!(x, "  <uuid>{}</uuid>", esc(&c.uuid));
    if !c.description.is_empty() {
        let _ = writeln!(x, "  <description>{}</description>", esc(&c.description));
    }
    let _ = writeln!(
        x,
        "  <metadata>\n    <enzim:vm pool='{}' os='{}'/>\n  </metadata>",
        esc(&c.pool),
        match c.os {
            VmOs::Windows11 => "windows11",
            VmOs::Linux => "linux",
            VmOs::Generic => "generic",
        }
    );
    let _ = writeln!(x, "  <memory unit='b'>{}</memory>", c.memory.max_bytes);
    let current = if c.memory.balloon {
        c.memory.current_bytes
    } else {
        c.memory.max_bytes
    };
    let _ = writeln!(x, "  <currentMemory unit='b'>{current}</currentMemory>");
    if c.memory.hugepages || shared_memory {
        x.push_str("  <memoryBacking>\n");
        if c.memory.hugepages {
            x.push_str("    <hugepages/>\n");
        }
        if shared_memory {
            // virtiofs needs guest memory the daemon can map.
            if !c.memory.hugepages {
                x.push_str("    <source type='memfd'/>\n");
            }
            x.push_str("    <access mode='shared'/>\n");
        }
        x.push_str("  </memoryBacking>\n");
    }
    let _ = writeln!(x, "  <vcpu placement='static'>{vcpus}</vcpu>");
    if !c.cpu.pinning.is_empty() {
        x.push_str("  <cputune>\n");
        for (vcpu, host) in c.cpu.pinning.iter().enumerate() {
            let _ = writeln!(x, "    <vcpupin vcpu='{vcpu}' cpuset='{host}'/>");
        }
        x.push_str("  </cputune>\n");
    }

    // Firmware.
    x.push_str("  <os>\n    <type arch='x86_64' machine='q35'>hvm</type>\n");
    if uefi {
        let code = if secure { OVMF_CODE_SECURE } else { OVMF_CODE };
        let _ = writeln!(
            x,
            "    <loader readonly='yes' secure='{}' type='pflash' format='raw'>{code}</loader>",
            if secure { "yes" } else { "no" }
        );
        // The variable store is created with the VM (enrolled with
        // Microsoft's keys for Secure Boot) and kept in its dataset.
        let _ = writeln!(x, "    <nvram format='raw'>{}</nvram>", esc(&p.nvram()));
    }
    x.push_str("    <bootmenu enable='yes' timeout='2000'/>\n  </os>\n");

    x.push_str("  <features>\n    <acpi/>\n    <apic/>\n");
    if secure {
        x.push_str("    <smm state='on'/>\n");
    }
    if windows {
        x.push_str(concat!(
            "    <hyperv mode='custom'>\n",
            "      <relaxed state='on'/>\n      <vapic state='on'/>\n",
            "      <spinlocks state='on' retries='8191'/>\n      <vpindex state='on'/>\n",
            "      <runtime state='on'/>\n      <synic state='on'/>\n      <stimer state='on'/>\n",
            "      <reset state='on'/>\n      <frequencies state='on'/>\n",
            "      <tlbflush state='on'/>\n      <ipi state='on'/>\n",
            "    </hyperv>\n",
            "    <vmport state='off'/>\n",
        ));
    }
    if c.pci.iter().any(|d| d.vendor_id == "10de")
        || c.mdev.iter().any(|m| m.type_name.starts_with("nvidia-"))
    {
        // Some NVIDIA drivers refuse to start when they see a hypervisor.
        x.push_str("    <kvm>\n      <hidden state='on'/>\n    </kvm>\n");
    }
    x.push_str("  </features>\n");
    let _ = writeln!(
        x,
        "  <cpu mode='host-passthrough' check='none' migratable='off'>\n    <topology sockets='{}' dies='1' cores='{}' threads='{}'/>\n    <cache mode='passthrough'/>\n  </cpu>",
        c.cpu.sockets, c.cpu.cores, c.cpu.threads
    );
    let _ = writeln!(
        x,
        "  <clock offset='{}'>\n    <timer name='rtc' tickpolicy='catchup'/>\n    <timer name='pit' tickpolicy='delay'/>\n    <timer name='hpet' present='no'/>{}\n  </clock>",
        if windows { "localtime" } else { "utc" },
        if windows {
            "\n    <timer name='hypervclock' present='yes'/>"
        } else {
            ""
        }
    );
    x.push_str("  <on_poweroff>destroy</on_poweroff>\n  <on_reboot>restart</on_reboot>\n  <on_crash>destroy</on_crash>\n");
    x.push_str("  <pm>\n    <suspend-to-mem enabled='no'/>\n    <suspend-to-disk enabled='no'/>\n  </pm>\n");

    // Devices.
    x.push_str("  <devices>\n    <emulator>/usr/bin/qemu-system-x86_64</emulator>\n");
    // A VM with no disk of its own starts from the drive it was given.
    let mut boot = 1;
    let mut drives = Vec::new();
    if c.disks.is_empty() {
        for dev in &c.pci {
            if inputs.pci_drives.contains(&dev.address) {
                drives.push((dev.address.as_str(), boot));
                boot += 1;
            }
        }
    }
    let mut vd = 0;
    let mut sd = 0;
    let mut scsi = false;
    for disk in &c.disks {
        let (dev, bus) = match disk.bus {
            VmDiskBus::Virtio => {
                vd += 1;
                (target_name("vd", vd - 1), "virtio")
            }
            VmDiskBus::Sata => {
                sd += 1;
                (target_name("sd", sd - 1), "sata")
            }
            VmDiskBus::Scsi => {
                scsi = true;
                sd += 1;
                (target_name("sd", sd - 1), "scsi")
            }
        };
        let source = match &disk.source {
            VmDiskSource::Volume { format, .. } => {
                let path = p.volume_path(&disk.id, *format);
                let block = path.starts_with("/dev/");
                let driver_type = if *format == VmImageFormat::Qcow2 {
                    "qcow2"
                } else {
                    "raw"
                };
                (block, path, driver_type)
            }
            VmDiskSource::Physical { by_id, .. } => (true, by_id.clone(), "raw"),
        };
        let (block, path, driver_type) = source;
        let _ = writeln!(
            x,
            "    <disk type='{}' device='disk'>\n      <driver name='qemu' type='{driver_type}' cache='none' io='native' discard='unmap'/>\n      <source {}='{}'/>\n      <target dev='{dev}' bus='{bus}'/>\n      <serial>{}</serial>\n      <boot order='{boot}'/>\n    </disk>",
            if block { "block" } else { "file" },
            if block { "dev" } else { "file" },
            esc(&path),
            esc(&disk.id),
        );
        boot += 1;
    }
    for drive in &c.cdroms {
        sd += 1;
        let dev = target_name("sd", sd - 1);
        let source = if drive.iso.is_empty() {
            String::new()
        } else {
            // Library images stay owned by the dashboard; QEMU only reads
            // them, so libvirt must not relabel them.
            format!(
                "      <source file='{}/{}'>\n        <seclabel model='dac' relabel='no'/>\n      </source>\n",
                esc(inputs.library),
                esc(&drive.iso)
            )
        };
        let _ = writeln!(
            x,
            "    <disk type='file' device='cdrom'>\n      <driver name='qemu' type='raw'/>\n{source}      <target dev='{dev}' bus='sata'/>\n      <readonly/>\n      <boot order='{boot}'/>\n    </disk>"
        );
        boot += 1;
    }
    if scsi {
        x.push_str("    <controller type='scsi' model='virtio-scsi'/>\n");
    }
    x.push_str("    <controller type='usb' model='qemu-xhci' ports='15'/>\n");
    for nic in &c.networks {
        let model = match nic.model {
            VmNicModel::Virtio => "virtio",
            VmNicModel::E1000e => "e1000e",
        };
        let (kind, source) = match &nic.mode {
            VmNetworkMode::Nat => ("network", format!("<source network='{NAT_NETWORK}'/>")),
            VmNetworkMode::Lan { interface } => (
                "direct",
                format!("<source dev='{}' mode='bridge'/>", esc(interface)),
            ),
            VmNetworkMode::Bridge { bridge } => {
                ("bridge", format!("<source bridge='{}'/>", esc(bridge)))
            }
        };
        let _ = writeln!(
            x,
            "    <interface type='{kind}'>\n      <mac address='{}'/>\n      {source}\n      <model type='{model}'/>\n    </interface>",
            esc(&nic.mac)
        );
    }
    for folder in &c.shared_folders {
        let Some((_, dir)) = inputs.share_paths.iter().find(|(n, _)| *n == folder.share) else {
            continue;
        };
        let _ = writeln!(
            x,
            "    <filesystem type='mount' accessmode='passthrough'>\n      <driver type='virtiofs'/>\n      <source dir='{}'/>\n      <target dir='{}'/>{}\n    </filesystem>",
            esc(dir),
            esc(&folder.tag),
            if folder.read_only {
                "\n      <readonly/>"
            } else {
                ""
            }
        );
    }
    if c.tpm {
        let _ = writeln!(
            x,
            "    <tpm model='tpm-crb'>\n      <backend type='emulator' version='2.0'>\n        <source type='dir' path='{}'/>\n      </backend>\n    </tpm>",
            esc(&p.tpm())
        );
    }
    for dev in &c.pci {
        let igd = igd::is_igd(&dev.vendor_id, &dev.address);
        let rom = if dev.rom.is_empty() && igd && uefi {
            format!("\n      <rom file='{}'/>", igd::HELPER_ROM)
        } else if dev.rom.is_empty() {
            String::new()
        } else {
            format!(
                "\n      <rom file='{}/vbios/{}'/>",
                esc(inputs.library),
                esc(&dev.rom)
            )
        };
        let order = drives
            .iter()
            .find(|(a, _)| *a == dev.address)
            .map(|(_, n)| format!("\n      <boot order='{n}'/>"))
            .unwrap_or_default();
        // Built-in graphics: at the address its firmware expects, and never
        // handed back to the server's own driver (see `igd`).
        let place = if igd {
            format!(
                "\n      <alias name='{IGD_ALIAS}'/>\n      <address type='pci' {}/>",
                pci_address_attrs(igd::ADDRESS)
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            x,
            "    <hostdev mode='subsystem' type='pci' managed='{}'>\n      <source>\n        <address {}/>\n      </source>{order}{rom}{place}\n    </hostdev>",
            if igd { "no" } else { "yes" },
            pci_address_attrs(&dev.address)
        );
    }
    for dev in &c.mdev {
        let display_attrs = if dev.display {
            " display='on' ramfb='on'"
        } else {
            ""
        };
        let _ = writeln!(
            x,
            "    <hostdev mode='subsystem' type='mdev' managed='no' model='vfio-pci'{display_attrs}>\n      <source>\n        <address uuid='{}'/>\n      </source>\n    </hostdev>",
            esc(&dev.uuid)
        );
    }
    for (idx, dev) in c.usb.iter().enumerate() {
        // Optional: the VM still starts when the device is unplugged.
        // When a specific bus/device was resolved (for disambiguation by
        // serial or port), address that exact instance; otherwise match by
        // vendor/product IDs.
        if let Some((bus, device)) = inputs.usb_resolved.get(idx).copied().flatten() {
            let _ = writeln!(
                x,
                "    <hostdev mode='subsystem' type='usb' managed='yes'>\n      <source startupPolicy='optional'>\n        <address bus='{bus}' device='{device}'/>\n      </source>\n    </hostdev>",
            );
        } else {
            let _ = writeln!(
                x,
                "    <hostdev mode='subsystem' type='usb' managed='yes'>\n      <source startupPolicy='optional'>\n        <vendor id='0x{}'/>\n        <product id='0x{}'/>\n      </source>\n    </hostdev>",
                esc(&dev.vendor_id),
                esc(&dev.product_id)
            );
        }
    }
    // An absolute pointer, so the browser console's mouse lines up.
    x.push_str("    <input type='tablet' bus='usb'/>\n    <input type='keyboard' bus='ps2'/>\n");
    // The console is a VNC socket only the server can open; the dashboard
    // relays it over its own HTTPS. No port is opened.
    let screen = dashboard_screen(c);
    if screen {
        x.push_str("    <graphics type='vnc'>\n      <listen type='socket'/>\n    </graphics>\n");
    }
    let needs_egl_headless = c.graphics.accel3d || c.mdev.iter().any(|m| m.display);
    if needs_egl_headless {
        let render_node = if !c.graphics.render_node.is_empty() {
            Some(c.graphics.render_node.as_str())
        } else {
            inputs.render_node
        };
        if let Some(node) = render_node {
            let _ = writeln!(
                x,
                "    <graphics type='egl-headless'>\n      <gl rendernode='{}'/>\n    </graphics>",
                esc(node)
            );
        } else {
            x.push_str("    <graphics type='egl-headless'/>\n");
        }
    }
    if !screen {
        x.push_str("    <video>\n      <model type='none'/>\n    </video>\n");
    } else if c.graphics.accel3d {
        let blob = if c.graphics.vulkan { " blob='on'" } else { "" };
        let _ = writeln!(
            x,
            "    <video>\n      <model type='virtio' heads='1' primary='yes'{blob}>\n        <acceleration accel3d='yes'/>\n      </model>\n    </video>"
        );
    } else {
        let video = match c.os {
            VmOs::Linux => "virtio",
            VmOs::Windows11 | VmOs::Generic => "vga",
        };
        let _ = writeln!(
            x,
            "    <video>\n      <model type='{video}' heads='1' primary='yes'/>\n    </video>"
        );
    }
    if c.memory.balloon {
        x.push_str(
            "    <memballoon model='virtio'>\n      <stats period='5'/>\n    </memballoon>\n",
        );
    } else {
        x.push_str("    <memballoon model='none'/>\n");
    }
    x.push_str("    <channel type='unix'>\n      <target type='virtio' name='org.qemu.guest_agent.0'/>\n    </channel>\n");
    x.push_str("    <rng model='virtio'>\n      <backend model='random'>/dev/urandom</backend>\n    </rng>\n");
    x.push_str("    <serial type='pty'>\n      <target port='0'/>\n    </serial>\n");
    x.push_str("  </devices>\n");
    if let Some(gms) = inputs.igd_gms {
        let _ = writeln!(
            x,
            "  <qemu:override>\n    <qemu:device alias='{IGD_ALIAS}'>\n      <qemu:frontend>\n        <qemu:property name='x-igd-gms' type='unsigned' value='{gms}'/>\n      </qemu:frontend>\n    </qemu:device>\n  </qemu:override>"
        );
    }
    x.push_str("</domain>\n");
    x
}

/// The NAT network: DHCP on a private subnet, forwarded through the
/// server's own address. `subnet` is the third octet of `192.168.X.0/24`.
pub fn nat_network(subnet: u8) -> String {
    format!(
        "<network>\n  <name>{NAT_NETWORK}</name>\n  <forward mode='nat'/>\n  <bridge name='{NAT_BRIDGE}' stp='on' delay='0'/>\n  <ip address='192.168.{subnet}.1' netmask='255.255.255.0'>\n    <dhcp>\n      <range start='192.168.{subnet}.100' end='192.168.{subnet}.254'/>\n    </dhcp>\n  </ip>\n</network>\n"
    )
}

/// The first `192.168.X.0/24` for the NAT network that no route on the
/// server already uses. `routes` are the destination networks in
/// `/proc/net/route` order (little-endian hex as the kernel writes them).
pub fn nat_subnet(routes: &[String]) -> u8 {
    let used: Vec<(u8, u8, u8)> = routes
        .iter()
        .filter_map(|hex| {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let b = v.to_le_bytes();
            Some((b[0], b[1], b[2]))
        })
        .collect();
    [122u8, 123, 124, 150, 151, 200, 201]
        .into_iter()
        .find(|s| !used.contains(&(192, 168, *s)))
        .unwrap_or(122)
}

/// The VNC socket path in a running domain's live XML.
pub fn vnc_socket(live_xml: &str) -> Option<String> {
    let start = live_xml.find("<graphics type='vnc'")?;
    let rest = &live_xml[start..];
    let end = rest.find("</graphics>").unwrap_or(rest.len());
    let block = &rest[..end];
    let at = block.find("socket='")? + "socket='".len();
    let path = &block[at..];
    let path = &path[..path.find('\'')?];
    path.starts_with('/').then(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset;
    use enzimos_server_protocol::{PoolKind, VmPci, VmSharedFolder, VmUsb};

    fn render_for(c: &VmConfig, kind: PoolKind) -> String {
        let paths = VmPaths::new(kind, &c.pool, &c.name);
        let shares = vec![("media".to_owned(), "/srv/pools/tank/media".to_owned())];
        render(
            c,
            &Inputs {
                paths: &paths,
                library: "/srv/vm-library",
                share_paths: &shares,
                render_node: Some("/dev/dri/renderD128"),
                usb_resolved: &[],
                pci_drives: &["0000:01:00.0".into()],
                igd_gms: Some(2),
            },
        )
    }

    fn windows() -> VmConfig {
        let mut c = preset(
            VmOs::Windows11,
            "win11",
            "tank",
            "Win11_x64.iso",
            &["virtio-win.iso".into()],
        );
        c.uuid = "6f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5b".into();
        c.networks[0].mac = "52:54:00:12:34:56".into();
        c
    }

    #[test]
    fn windows_has_secure_boot_tpm_and_hyperv() {
        let x = render_for(&windows(), PoolKind::Zfs);
        assert!(x.contains("<loader readonly='yes' secure='yes' type='pflash' format='raw'>/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd</loader>"));
        assert!(x.contains("<nvram format='raw'>/srv/pools/tank/vms/win11/nvram.fd</nvram>"));
        assert!(x.contains("<smm state='on'/>"));
        assert!(x.contains("<source type='dir' path='/srv/pools/tank/vms/win11/tpm'/>"));
        assert!(x.contains("<hyperv mode='custom'>"));
        assert!(x.contains("<clock offset='localtime'>"));
        assert!(x.contains("<source dev='/dev/zvol/tank/vms/win11/disk0'/>"));
        assert!(x.contains("<target dev='vda' bus='virtio'/>"));
        // Both ISOs on SATA drives after the disk, read-only, not relabelled.
        assert!(x.contains("<source file='/srv/vm-library/Win11_x64.iso'>"));
        assert!(x.contains("<source file='/srv/vm-library/virtio-win.iso'>"));
        assert_eq!(x.matches("relabel='no'").count(), 2);
        assert!(
            x.contains("<target dev='sda' bus='sata'/>")
                && x.contains("<target dev='sdb' bus='sata'/>")
        );
        assert!(x.contains("<boot order='3'/>"));
        assert!(x.contains("<source network='enzimos-nat'/>"));
        assert!(x.contains("<mac address='52:54:00:12:34:56'/>"));
        assert!(x.contains("<listen type='socket'/>"));
        assert!(x.contains("<memballoon model='none'/>"));
        assert!(!x.contains("<kvm>"));
    }

    #[test]
    fn linux_on_btrfs_with_everything() {
        let mut c = preset(VmOs::Linux, "deb", "fast", "", &[]);
        c.uuid = "6f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5b".into();
        c.disks[0].source = VmDiskSource::Volume {
            size_bytes: crate::GIB * 10,
            format: VmImageFormat::Qcow2,
        };
        c.disks.push(enzimos_server_protocol::VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Scsi,
            source: VmDiskSource::Physical {
                disk_id: "wwn-0x5".into(),
                by_id: "/dev/disk/by-id/wwn-0x5".into(),
                model: "m".into(),
                serial: "s".into(),
                size_bytes: 1,
            },
        });
        c.cpu.pinning = vec![2, 3];
        c.memory.balloon = false;
        c.memory.current_bytes = c.memory.max_bytes;
        c.memory.hugepages = true;
        c.networks[0].mode = VmNetworkMode::Lan {
            interface: "enp3s0".into(),
        };
        c.shared_folders = vec![VmSharedFolder {
            share: "media".into(),
            tag: "media".into(),
            read_only: true,
        }];
        c.pci = vec![VmPci {
            address: "0000:02:00.1".into(),
            vendor_id: "10de".into(),
            device_id: "228e".into(),
            name: "Audio".into(),
            rom: "rtx3060.rom".into(),
            rom_sha256: String::new(),
            path: String::new(),
            serial: String::new(),
        }];
        c.usb = vec![VmUsb {
            vendor_id: "046d".into(),
            product_id: "c52b".into(),
            name: "Receiver".into(),
            serial: String::new(),
            port: String::new(),
        }];
        c.description = "Media <server> & friends".into();
        let x = render_for(&c, PoolKind::Btrfs);
        assert!(x.contains("<loader readonly='yes' secure='no' type='pflash' format='raw'>/usr/share/edk2/x64/OVMF_CODE.4m.fd</loader>"));
        assert!(!x.contains("<tpm"));
        assert!(x.contains(
            "<driver name='qemu' type='qcow2' cache='none' io='native' discard='unmap'/>"
        ));
        assert!(x.contains("<source file='/srv/pools/fast/vms/deb/disk0.qcow2'/>"));
        assert!(x.contains("<source dev='/dev/disk/by-id/wwn-0x5'/>"));
        assert!(x.contains("<controller type='scsi' model='virtio-scsi'/>"));
        assert!(x.contains("<vcpupin vcpu='1' cpuset='3'/>"));
        assert!(x.contains(
            "<memoryBacking>\n    <hugepages/>\n    <access mode='shared'/>\n  </memoryBacking>"
        ));
        assert!(x.contains("<source dev='enp3s0' mode='bridge'/>"));
        assert!(x.contains(
            "<source dir='/srv/pools/tank/media'/>\n      <target dir='media'/>\n      <readonly/>"
        ));
        assert!(x.contains("<address domain='0x0000' bus='0x02' slot='0x00' function='0x1'/>"));
        assert!(x.contains("<rom file='/srv/vm-library/vbios/rtx3060.rom'/>"));
        assert!(x.contains("<kvm>\n      <hidden state='on'/>"));
        assert!(x.contains("<vendor id='0x046d'/>"));
        assert!(x.contains("<description>Media &lt;server&gt; &amp; friends</description>"));
        // The cdrom with no ISO is an empty drive.
        assert!(x.contains("<disk type='file' device='cdrom'>\n      <driver name='qemu' type='raw'/>\n      <target dev='sdb' bus='sata'/>"));
    }

    #[test]
    fn built_in_graphics_and_a_drive_start_like_the_real_machine() {
        let mut c = preset(VmOs::Linux, "desk", "fast", "", &[]);
        c.disks.clear();
        let device = |address: &str, vendor: &str, device: &str| VmPci {
            address: address.into(),
            vendor_id: vendor.into(),
            device_id: device.into(),
            name: "x".into(),
            rom: String::new(),
            rom_sha256: String::new(),
            path: String::new(),
            serial: String::new(),
        };
        c.pci = vec![
            device("0000:00:02.0", "8086", "4680"),
            device("0000:01:00.0", "15b7", "5030"),
        ];
        let x = render_for(&c, PoolKind::Btrfs);
        let hostdevs: Vec<&str> = x.split("<hostdev").skip(1).collect();
        assert!(hostdevs[0].contains("managed='no'"));
        assert!(hostdevs[0].contains(crate::igd::HELPER_ROM));
        assert!(hostdevs[0].contains(
            "<address type='pci' domain='0x0000' bus='0x00' slot='0x02' function='0x0'/>"
        ));
        assert!(hostdevs[1].contains("<boot order='1'/>"));
        assert_eq!(x.matches("<boot order='1'/>").count(), 1);
        assert!(x.contains("name='x-igd-gms' type='unsigned' value='2'"));
        assert!(!x.contains("type='vnc'") && x.contains("<model type='none'/>"));
        assert!(!x.contains("<hidden"));
        // The person's own ROM replaces ours, and the rescue switch brings
        // the dashboard's screen back.
        c.pci[0].rom = "own.rom".into();
        c.graphics.rescue_screen = true;
        let x = render_for(&c, PoolKind::Btrfs);
        assert!(x.contains("vbios/own.rom") && !x.contains(crate::igd::HELPER_ROM));
        assert!(x.contains("type='vnc'") && !x.contains("<model type='none'/>"));
    }

    #[test]
    fn escaping() {
        assert_eq!(esc("a'b\"<&>\u{1}"), "a&apos;b&quot;&lt;&amp;&gt;");
    }
}
