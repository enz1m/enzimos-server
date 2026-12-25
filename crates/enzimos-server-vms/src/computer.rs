//! "Check this computer": whether a VM could have its built-in graphics with
//! the monitor, and its SSDs.
//!
//! It only reads what the kernel already knows (`/sys` and `/proc`). No disk
//! is opened or mounted, no driver changes and nothing is written, so it also
//! runs from the installer's USB stick before anything is installed.

use std::path::Path;

use enzimos_server_protocol::{CheckPoint, CheckState, ComputerCheck, PciDevice, PciKind};

use crate::host::{self, entries, link_name, read};
use crate::igd;

fn point(state: CheckState, title: impl Into<String>, text: impl Into<String>) -> CheckPoint {
    CheckPoint {
        state,
        title: title.into(),
        text: text.into(),
    }
}

/// Checks the computer below `root`. `devices` are its PCI devices, with
/// what the server uses them for; `uses_known` is false when it can't tell.
pub fn check(root: &Path, devices: &[PciDevice], uses_known: bool) -> ComputerCheck {
    let kvm = host::kvm(root);
    let mut points = vec![
        if root.join("sys/firmware/efi").exists() {
            point(
                CheckState::Good,
                "Firmware",
                "The computer starts with UEFI.",
            )
        } else {
            point(
                CheckState::Problem,
                "Firmware",
                "The computer started in the old BIOS mode. enzimOS Server needs UEFI. Turn it on in the firmware settings.",
            )
        },
        match &kvm.problem {
            None => point(
                CheckState::Good,
                "Processor",
                format!("{} can run virtual machines.", kvm.model),
            ),
            Some(why) => point(CheckState::Problem, "Processor", why),
        },
    ];
    points.extend(isolation(root, &kvm.vendor));
    let graphics: Vec<&PciDevice> = devices
        .iter()
        .filter(|d| d.kind == PciKind::Gpu && d.physfn.is_none())
        .collect();
    if graphics.is_empty() {
        points.push(point(
            CheckState::Note,
            "Graphics",
            "No graphics were found, so a VM can't show anything on a monitor here.",
        ));
    }
    for gpu in graphics {
        points.push(self::graphics(root, gpu, devices));
    }
    points.extend(monitors(root, devices));
    for address in host::pci_drives(root) {
        if let Some(d) = devices.iter().find(|d| d.address == address) {
            points.push(drive(root, d, devices, uses_known));
        }
    }
    let state = points
        .iter()
        .map(|p| p.state)
        .max()
        .unwrap_or(CheckState::Note);
    let summary = match state {
        CheckState::Problem => {
            "Something stands in the way of giving this computer's devices to a VM."
        }
        _ => {
            "Nothing found stands in the way of giving this computer's devices to a VM. Whether the monitor then shows a picture, only a try can tell."
        }
    };
    ComputerCheck {
        summary: summary.into(),
        state,
        points,
    }
}

/// The IOMMU and its interrupt remapping.
fn isolation(root: &Path, vendor: &str) -> Vec<CheckPoint> {
    const TITLE: &str = "Devices for VMs";
    if entries(root.join("sys/kernel/iommu_groups")).is_empty() {
        let (state, text) = if vendor != "amd"
            && root.join("sys/firmware/acpi/tables/DMAR").exists()
        {
            (
                CheckState::Note,
                "The firmware offers it (Intel VT-d), but this start didn't switch it on. On the server: System devices, \u{201c}Let VMs use this server\u{2019}s hardware directly\u{201d}, then restart. The other points here say more after that.".to_owned(),
            )
        } else {
            (
                CheckState::Problem,
                format!(
                    "It is off, so no device can go to a VM. Turn on {} in the firmware settings.",
                    if vendor == "amd" {
                        "AMD-Vi (IOMMU)"
                    } else {
                        "Intel VT-d"
                    }
                ),
            )
        };
        return vec![point(state, TITLE, text)];
    }
    let remapped = read(root.join("proc/interrupts")).is_some_and(|t| t.contains("IR-"));
    vec![
        point(
            CheckState::Good,
            TITLE,
            "The computer can keep a VM's devices apart from everything else (IOMMU).",
        ),
        if remapped {
            point(
                CheckState::Good,
                "Interrupts of devices",
                "They are kept apart too (interrupt remapping).",
            )
        } else {
            point(
                CheckState::Problem,
                "Interrupts of devices",
                "The computer can't keep them apart (interrupt remapping is off), so VMs with devices don't start. Look for VT-d or x2APIC in the firmware settings, or for a newer firmware.",
            )
        },
    ]
}

/// The other devices that only go to a VM together with this one.
fn together(d: &PciDevice, devices: &[PciDevice]) -> Vec<String> {
    devices
        .iter()
        .filter(|o| {
            o.address != d.address
                && o.kind != PciKind::Bridge
                && d.iommu_group.is_some()
                && o.iommu_group == d.iommu_group
        })
        .map(|o| format!("{} ({})", o.name, o.address))
        .collect()
}

fn group(d: &PciDevice, others: &[String]) -> String {
    match d.iommu_group {
        None => String::new(),
        Some(g) if others.is_empty() => format!(" It is alone in its group ({g})."),
        Some(g) => format!(
            " It goes to a VM only together with the rest of its group ({g}): {}.",
            others.join(", ")
        ),
    }
}

fn graphics(root: &Path, d: &PciDevice, devices: &[PciDevice]) -> CheckPoint {
    let others = together(d, devices);
    let mut state = if others.is_empty() {
        CheckState::Good
    } else {
        CheckState::Note
    };
    let mut text = if igd::is_igd(&d.vendor_id, &d.address) {
        let known = igd::gms(&d.device_id).is_some();
        if !known {
            state = CheckState::Note;
        }
        let mut text = if known {
            "Built-in Intel graphics of the 12th to 14th desktop generation. The settings a VM needs for them are known.".to_owned()
        } else {
            "Built-in Intel graphics. The settings a VM needs are known for the 12th to 14th desktop generation only; with this one it may work or not.".to_owned()
        };
        if opregion(root) {
            text.push_str(" The firmware offers the table of its monitor connectors, which the server passes on to the VM, so every output of the chip can work once the VM's own graphics driver runs. Until then the monitor stays dark: the VM's start menu isn't visible, and a question for a disk password only if that system loads the Intel driver early. With your own ROM file for the chip, these can be visible too.");
        } else {
            state = CheckState::Problem;
            text.push_str(" The firmware doesn't offer the table of its monitor connectors, so a monitor would stay dark.");
        }
        text
    } else {
        "A graphics card.".to_owned()
    };
    text.push_str(&group(d, &others));
    if d.boot_vga {
        state = state.max(CheckState::Note);
        text.push_str(" It shows this computer's own screen now. When a VM takes it, that screen goes dark until the server restarts; the dashboard goes on working.");
    }
    point(state, format!("{} ({})", d.name, d.address), text)
}

/// Whether the chip points at a table of connectors (ASLS, at 0xfc).
fn opregion(root: &Path) -> bool {
    std::fs::read(
        root.join("sys/bus/pci/devices")
            .join(igd::ADDRESS)
            .join("config"),
    )
    .is_ok_and(|c| {
        c.get(0xfc..0x100)
            .is_some_and(|a| a != [0; 4] && a != [0xff; 4])
    })
}

/// The connectors with a monitor, by the graphics they belong to.
fn monitors(root: &Path, devices: &[PciDevice]) -> Option<CheckPoint> {
    let drm = root.join("sys/class/drm");
    let mut found = Vec::new();
    let mut connectors = false;
    for entry in entries(&drm) {
        let Some((card, connector)) = entry.split_once('-') else {
            continue;
        };
        let Some(address) = link_name(drm.join(card).join("device")) else {
            continue;
        };
        let Some(d) = devices.iter().find(|d| d.address == address) else {
            continue;
        };
        connectors = true;
        if read(drm.join(&entry).join("status")).as_deref() == Some("connected") {
            found.push(format!("{} of {}", connector_name(connector), d.name));
        }
    }
    let text = match (connectors, found.is_empty()) {
        (_, false) => format!(
            "In use now: {}. Give the VM the graphics the monitor is connected to.",
            found.join(", ")
        ),
        (true, true) => "No monitor is connected to any output, or it is off.".to_owned(),
        // Without the graphics' own driver nobody can tell.
        (false, true) => return None,
    };
    Some(point(CheckState::Note, "Monitor", text))
}

fn connector_name(name: &str) -> String {
    let (kind, number) = name.rsplit_once('-').unwrap_or((name, ""));
    match kind {
        "eDP" | "LVDS" | "DSI" => "the built-in screen".to_owned(),
        "HDMI-A" | "HDMI-B" => format!("HDMI {number}"),
        "DP" => format!("DisplayPort {number}"),
        "DVI-D" | "DVI-I" | "DVI-A" => format!("DVI {number}"),
        _ => name.to_owned(),
    }
}

fn drive(root: &Path, d: &PciDevice, devices: &[PciDevice], uses_known: bool) -> CheckPoint {
    let base = root.join("sys/bus/pci/devices").join(&d.address);
    let controller = entries(base.join("nvme")).into_iter().next();
    let of = |name: &str| read(base.join("nvme").join(controller.as_ref()?).join(name));
    let title = match (of("model"), of("serial")) {
        // The end of the serial number tells two of the same model apart.
        (Some(model), Some(serial)) => format!(
            "{}{model} \u{2026}{} ({})",
            if model.contains("SSD") { "" } else { "SSD " },
            serial
                .chars()
                .skip(serial.chars().count().saturating_sub(4))
                .collect::<String>(),
            d.address
        ),
        _ => format!("SSD {} ({})", d.name, d.address),
    };
    let others = together(d, devices);
    let (state, mut text) = if let Some(vm) = d.used_by.first() {
        (CheckState::Good, format!("It is given to the VM {vm}."))
    } else if let Some(used) = &d.host_use {
        (
            CheckState::Note,
            format!("The server uses it itself: it {used}. It can't go to a VM."),
        )
    } else if !uses_known {
        (
            CheckState::Note,
            "The server can't tell now whether it uses it itself, so it can't say whether it can go to a VM. Check again later.".to_owned(),
        )
    } else if others.is_empty() {
        (
            CheckState::Good,
            "It can go to a VM as a whole, and a system on it can start there.".to_owned(),
        )
    } else {
        (
            CheckState::Note,
            "It can go to a VM, but not alone.".to_owned(),
        )
    };
    text.push_str(&group(d, &others));
    text.push_str(" What is on it wasn't looked at.");
    point(state, title, text)
}

/// The report as text, for a terminal.
pub fn text(check: &ComputerCheck) -> String {
    let mut out = format!("{}\n", check.summary);
    for p in &check.points {
        let mark = match p.state {
            CheckState::Good => "OK",
            CheckState::Note => "Note",
            CheckState::Problem => "Problem",
        };
        out.push_str(&format!("\n[{mark}] {}\n  {}\n", p.title, p.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostUses, PciNames, pci_devices};

    #[test]
    fn a_computer_is_judged_from_what_the_kernel_knows() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |path: &str, bytes: &[u8]| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let link = |path: &str, to: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, path).unwrap();
        };
        let device = |address: &str, vendor: &str, id: &str, class: &str, group: &str| {
            let base = format!("sys/bus/pci/devices/{address}");
            put(&format!("{base}/vendor"), vendor.as_bytes());
            put(&format!("{base}/device"), id.as_bytes());
            put(&format!("{base}/class"), class.as_bytes());
            link(&format!("{base}/iommu_group"), &format!("../g/{group}"));
        };
        put(
            "proc/cpuinfo",
            b"vendor_id : GenuineIntel\nmodel name : X\n",
        );
        put("dev/kvm", b"");
        put("sys/firmware/efi/x", b"");
        put("sys/kernel/iommu_groups/0/type", b"DMA");
        put("proc/interrupts", b"16: 0 IR-IO-APIC 16-fasteoi\n");
        device("0000:00:02.0", "0x8086", "0x4680", "0x030000", "0");
        device("0000:01:00.0", "0x144d", "0xa80a", "0x010802", "7");
        put(
            "sys/bus/pci/devices/0000:01:00.0/nvme/nvme0/model",
            b"SSD A",
        );
        put(
            "sys/bus/pci/devices/0000:01:00.0/nvme/nvme0/serial",
            b"S123456",
        );
        let mut config = vec![0u8; 256];
        config[0xfc..].copy_from_slice(&[0, 0x80, 0xd8, 0xfe]);
        put("sys/bus/pci/devices/0000:00:02.0/config", &config);
        link("sys/class/drm/card0/device", "../../../0000:00:02.0");
        put("sys/class/drm/card0-HDMI-A-2/status", b"connected\n");
        put("sys/class/drm/card0-DP-1/status", b"disconnected\n");
        let look = || {
            let devices = pci_devices(root, &HostUses::default(), &PciNames::load(root)).unwrap();
            check(root, &devices, true)
        };
        let good = look();
        let all = text(&good);
        assert_eq!(good.state, CheckState::Note, "{all}");
        assert!(all.contains("HDMI 2 of") && !all.contains("DisplayPort"));
        assert!(all.contains("SSD A \u{2026}3456 (0000:01:00.0)"));
        assert!(all.contains("alone in its group (7)"));

        // The SSD shares its group, and the firmware has no connector table.
        device("0000:02:00.0", "0x8086", "0x15f3", "0x020000", "7");
        put("sys/bus/pci/devices/0000:00:02.0/config", &[0; 256]);
        let bad = look();
        assert_eq!(bad.state, CheckState::Problem);
        assert!(text(&bad).contains("(0000:02:00.0)"));
    }
}
