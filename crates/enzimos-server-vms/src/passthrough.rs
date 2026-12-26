//! Planning PCI passthrough.
//!
//! A device can only be given to a VM together with every other device in
//! its IOMMU group (PCI bridges excepted), because the IOMMU cannot isolate
//! them from each other. So choosing a GPU also brings its audio function,
//! and a device that shares a group with something the server needs (the
//! system disk's controller, the network card it is reached through) cannot
//! be passed through at all.

use enzimos_server_protocol::{IommuGroup, PciDevice, PciKind, VmPci};

use crate::host::PciIdentity;
use crate::{Problem, problem};

/// What passing the chosen devices through involves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PciPlan {
    /// Every device the VM gets: the chosen ones and their group companions,
    /// in address order.
    pub devices: Vec<VmPci>,
    /// Devices added because they share a group or slot with a chosen one.
    pub added: Vec<String>,
    /// Things the administrator should know, in plain words.
    pub warnings: Vec<String>,
    /// A device that shows the server's own screen goes with it; callers
    /// ask for explicit confirmation.
    pub console_loss: bool,
}

fn entry(d: &PciDevice) -> VmPci {
    VmPci {
        address: d.address.clone(),
        vendor_id: d.vendor_id.clone(),
        device_id: d.device_id.clone(),
        name: d.name.clone(),
        rom: String::new(),
        rom_sha256: String::new(),
        path: d.path.clone(),
        serial: d.serial.clone(),
    }
}

/// Whether the device that is at `want`'s address now is the one that was
/// chosen. Bus numbers can shift, so another card of the same model can get
/// the address: the slot has to be the same as well, and a drive's serial
/// number while the server can read it.
pub fn same(want: &VmPci, now: &PciIdentity) -> bool {
    !want.path.is_empty()
        && want.path == now.path
        && want.vendor_id == now.vendor_id
        && want.device_id == now.device_id
        && (want.serial.is_empty() || now.serial.is_empty() || want.serial == now.serial)
}

/// Refuses a device that isn't surely the one that was chosen.
pub fn check_same(want: &VmPci, d: &PciDevice) -> Result<(), Problem> {
    let now = PciIdentity {
        vendor_id: d.vendor_id.clone(),
        device_id: d.device_id.clone(),
        path: d.path.clone(),
        serial: d.serial.clone(),
    };
    if same(want, &now) {
        return Ok(());
    }
    Err(problem(
        "device-changed",
        if want.path.is_empty() {
            format!(
                "the server can't tell whether {} at {} is still the device you chose. Open the VM's Hardware, then PCI devices, and choose it again. If it was also ticked under System devices, tick it there again",
                want.name, want.address
            )
        } else {
            format!(
                "the device at {} is no longer the {} you chose, because a card or drive was added, removed or moved. Open the VM's Hardware, then PCI devices, and choose it again",
                want.address, want.name
            )
        },
    ))
}

/// The slot part of an address: `0000:02:00` of `0000:02:00.1`.
fn slot(address: &str) -> &str {
    address.rsplit_once('.').map_or(address, |(s, _)| s)
}

/// Plans passing `chosen` (addresses) through to the VM `vm`.
///
/// `groups` is `Err(reason)` when the IOMMU is off. `devices` carry
/// `host_use` and `used_by` (other VMs configured with them).
pub fn plan(
    vm: &str,
    chosen: &[String],
    devices: &[PciDevice],
    groups: &Result<Vec<IommuGroup>, String>,
) -> Result<PciPlan, Problem> {
    if chosen.is_empty() {
        return Ok(PciPlan::default());
    }
    let groups = groups
        .as_ref()
        .map_err(|why| problem("no-iommu", why.clone()))?;
    let find = |a: &str| devices.iter().find(|d| d.address == a);
    let mut out = PciPlan::default();
    let mut wanted: Vec<String> = Vec::new();
    for address in chosen {
        if !crate::names::valid_pci_address(address) {
            return Err(problem(
                "request-invalid",
                format!("{address} is not a PCI address"),
            ));
        }
        let device = find(address).ok_or_else(|| {
            problem(
                "device-not-found",
                format!("there is no PCI device {address}"),
            )
        })?;
        if device.kind == PciKind::Bridge {
            return Err(problem(
                "passthrough-refused",
                format!(
                    "{} is a PCI bridge, which cannot be given to a VM",
                    device.name
                ),
            ));
        }
    }
    // Everything that must go with the chosen devices: their IOMMU groups
    // and the other functions of their cards, followed until nothing new
    // comes in (a card's audio function can sit in another group, whose
    // members then come along too).
    let mut queue: Vec<(String, String)> = chosen.iter().map(|a| (a.clone(), a.clone())).collect();
    while let Some((address, because)) = queue.pop() {
        if wanted.contains(&address) {
            continue;
        }
        let Some(device) = find(&address) else {
            return Err(problem(
                "device-not-found",
                format!("there is no PCI device {address}"),
            ));
        };
        if device.kind == PciKind::Bridge {
            continue;
        }
        let group_id = device.iommu_group.ok_or_else(|| {
            problem(
                "passthrough-refused",
                format!(
                    "{} is in no IOMMU group, so it cannot be isolated",
                    device.name
                ),
            )
        })?;
        let group = groups.iter().find(|g| g.id == group_id).ok_or_else(|| {
            problem(
                "passthrough-refused",
                format!("IOMMU group {group_id} is missing"),
            )
        })?;
        if let Some(why) = &device.host_use {
            if why.contains("screen") && device.kind == PciKind::Gpu {
                out.console_loss = true;
                if crate::igd::is_igd(&device.vendor_id, &device.address) {
                    out.warnings.push(format!(
                        "The server's own screen goes dark when {vm} first starts, and comes back only after the server restarts. Use the dashboard from another device. {vm} shows its picture on the monitor and has no screen in the dashboard."
                    ));
                } else if crate::gpu::is_only_display_gpu(device, devices) {
                    out.warnings.push(format!(
                        "{} is the server's only display GPU. While {vm} runs, the physical screen stays dark; consider 3D acceleration or GPU sharing (SR-IOV) to keep the console working.",
                        device.name
                    ));
                } else {
                    out.warnings.push(format!(
                        "{} shows the server's own screen. While {vm} runs, the server's screen stays dark; use the dashboard from another device.",
                        device.name
                    ));
                }
            } else if address == because {
                return Err(problem(
                    "passthrough-refused",
                    format!(
                        "{} cannot be given to a VM: the server needs it, because it {why}.",
                        device.name
                    ),
                ));
            } else {
                let origin = find(&because).map_or(because.as_str(), |d| d.name.as_str());
                return Err(problem(
                    "passthrough-refused",
                    format!(
                        "{origin} has to go together with {} (IOMMU group {group_id}), which the server needs because it {why}. Devices in one group can only be given to a VM together; try another slot for the card.",
                        device.name
                    ),
                ));
            }
        }
        wanted.push(address.clone());
        if !chosen.contains(&address) {
            out.added.push(address.clone());
        }
        for member in &group.devices {
            queue.push((member.clone(), because.clone()));
        }
        // SR-IOV virtual functions live in their own IOMMU groups and share a
        // PCI slot with their parent PF and sibling VFs; never pull the PF or
        // sibling VFs along when passing through a single VF (or vice versa).
        if device.physfn.is_none() {
            for d in devices {
                if d.physfn.is_none() && slot(&d.address) == slot(&address) {
                    queue.push((d.address.clone(), because.clone()));
                }
            }
        }
    }
    out.added.sort();
    wanted.sort();
    for address in &wanted {
        let d = find(address).expect("found above");
        let others: Vec<&String> = d.used_by.iter().filter(|u| *u != vm).collect();
        if d.kind == PciKind::Storage && !others.is_empty() {
            return Err(problem(
                "device-busy",
                format!("{} or its disk belongs to {}", d.name, others[0]),
            ));
        }
        if !others.is_empty() {
            out.warnings.push(format!(
                "{} is also given to {}; only one of them can run at a time.",
                d.name,
                others
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if d.kind == PciKind::Gpu && d.vendor_id == "10de" {
            out.warnings.push(format!(
                "{}: install the GPU's own driver in the guest; the VM's screen in the dashboard shows only the emulated display.",
                d.name
            ));
        }
        out.devices.push(entry(d));
    }
    for address in &out.added {
        let d = find(address).expect("found above");
        out.warnings.push(format!(
            "{} ({address}) comes along: it is in the same IOMMU group or on the same card.",
            d.name
        ));
    }
    Ok(out)
}

/// Checks before starting that every configured device is still the same
/// card at the same address and that no running VM holds it.
pub fn check_start(
    vm: &str,
    configured: &[VmPci],
    devices: &[PciDevice],
    running_with: impl Fn(&str) -> Option<String>,
) -> Result<(), Problem> {
    for want in configured {
        let Some(d) = devices.iter().find(|d| d.address == want.address) else {
            return Err(problem(
                "device-missing",
                format!(
                    "{} ({}) is no longer in the server",
                    want.name, want.address
                ),
            ));
        };
        check_same(want, d)?;
        if let Some(other) = running_with(&want.address).filter(|o| o != vm) {
            return Err(problem(
                "device-busy",
                format!("{} is in use by {other}, which is running", want.name),
            ));
        }
        // Behind vfio-pci the server sees neither a drive's serial number nor
        // whether one of its own pools is on it.
        if d.kind == PciKind::Storage && d.driver == "vfio-pci" {
            return Err(problem(
                "device-changed",
                format!(
                    "the server can't check which drives are at {}, because {} is kept away from it since the start. Untick it under System devices if it is ticked there, then restart the server",
                    want.address, want.name
                ),
            ));
        }
        if want.serial.is_empty() != d.serial.is_empty() {
            return Err(problem(
                "device-changed",
                format!(
                    "the server can't compare the serial number of {} with the one it had when you chose it. Restart the server. If this comes back, open the VM's Hardware, then PCI devices, and choose it again",
                    want.name
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{self, HostUses, PciNames};

    fn host() -> (Vec<PciDevice>, Result<Vec<IommuGroup>, String>) {
        let dir = tempfile::tempdir().unwrap();
        host::fixture::desktop(dir.path());
        let uses = HostUses {
            system_disks: vec!["nvme0n1".into()],
            used_disks: vec![],
            uplinks: vec!["enp3s0".into()],
        };
        let devices = host::pci_devices(dir.path(), &uses, &PciNames::load(dir.path())).unwrap();
        let groups = host::iommu_groups(dir.path(), "intel");
        (devices, groups)
    }

    #[test]
    fn a_device_sharing_a_group_with_the_uplink_is_refused() {
        let (devices, groups) = host();
        let e = plan("nas", &["0000:04:00.0".into()], &devices, &groups).unwrap_err();
        assert_eq!(e.0, "passthrough-refused");
        assert!(e.1.contains("IOMMU group 13"), "{}", e.1);
        assert!(e.1.contains("network"), "{}", e.1);
    }

    #[test]
    fn host_devices_and_bridges_are_refused() {
        let (devices, groups) = host();
        let e = plan("x", &["0000:01:00.0".into()], &devices, &groups).unwrap_err();
        assert!(e.1.contains("system disk"), "{}", e.1);
        let e = plan("x", &["0000:00:1c.0".into()], &devices, &groups).unwrap_err();
        assert!(e.1.contains("bridge"), "{}", e.1);
        assert_eq!(
            plan("x", &["0000:09:00.0".into()], &devices, &groups)
                .unwrap_err()
                .0,
            "device-not-found"
        );
        assert_eq!(
            plan("x", &["nonsense".into()], &devices, &groups)
                .unwrap_err()
                .0,
            "request-invalid"
        );
    }

    #[test]
    fn without_an_iommu_nothing_passes() {
        let (devices, _) = host();
        let e = plan("x", &["0000:02:00.0".into()], &devices, &Err("off".into())).unwrap_err();
        assert_eq!(e, Problem("no-iommu", "off".into()));
        assert!(
            plan("x", &[], &devices, &Err("off".into()))
                .unwrap()
                .devices
                .is_empty()
        );
    }

    #[test]
    fn shared_devices_warn_and_busy_devices_block_the_start() {
        let (mut devices, groups) = host();
        for d in devices.iter_mut().filter(|d| d.address == "0000:02:00.0") {
            d.used_by = vec!["gaming".into()];
        }
        let p = plan("win11", &["0000:02:00.0".into()], &devices, &groups).unwrap();
        assert!(
            p.warnings
                .iter()
                .any(|w| w.contains("also given to gaming"))
        );
        let running = |a: &str| (a == "0000:02:00.0").then(|| "gaming".to_owned());
        assert_eq!(
            check_start("win11", &p.devices, &devices, running)
                .unwrap_err()
                .0,
            "device-busy"
        );
        assert!(check_start("win11", &p.devices, &devices, |_| None).is_ok());
        let mut storage = devices.clone();
        storage
            .iter_mut()
            .find(|d| d.address == "0000:02:00.0")
            .unwrap()
            .kind = PciKind::Storage;
        assert_eq!(
            plan("win11", &["0000:02:00.0".into()], &storage, &groups)
                .unwrap_err()
                .0,
            "device-busy"
        );
        assert!(plan("gaming", &["0000:02:00.0".into()], &storage, &groups).is_ok());
        let mut moved = p.devices.clone();
        moved[0].device_id = "1111".into();
        assert_eq!(
            check_start("win11", &moved, &devices, |_| None)
                .unwrap_err()
                .0,
            "device-changed"
        );
        moved = p.devices.clone();
        moved[0].path = "pci0000:00/1c.0/00.0".into();
        assert_eq!(
            check_start("win11", &moved, &devices, |_| None)
                .unwrap_err()
                .0,
            "device-changed"
        );
        moved[0].address = "0000:0f:00.0".into();
        assert_eq!(
            check_start("win11", &moved, &devices, |_| None)
                .unwrap_err()
                .0,
            "device-missing"
        );
    }
}
