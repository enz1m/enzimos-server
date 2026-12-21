//! Planning PCI passthrough.
//!
//! A device can only be given to a VM together with every other device in
//! its IOMMU group (PCI bridges excepted), because the IOMMU cannot isolate
//! them from each other. So choosing a GPU also brings its audio function,
//! and a device that shares a group with something the server needs (the
//! system disk's controller, the network card it is reached through) cannot
//! be passed through at all.

use enzimos_server_protocol::{IommuGroup, PciDevice, PciKind, VmPci};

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
    }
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
                if crate::gpu::is_only_display_gpu(device, devices) {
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
        if (d.vendor_id.as_str(), d.device_id.as_str())
            != (want.vendor_id.as_str(), want.device_id.as_str())
        {
            return Err(problem(
                "device-changed",
                format!(
                    "the card at {} is now {} instead of {}; choose the device again",
                    want.address, d.name, want.name
                ),
            ));
        }
        if let Some(other) = running_with(&want.address).filter(|o| o != vm) {
            return Err(problem(
                "device-busy",
                format!("{} is in use by {other}, which is running", want.name),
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
            pool_disks: vec![],
            uplinks: vec!["enp3s0".into()],
        };
        let devices = host::pci_devices(dir.path(), &uses, &PciNames::load(dir.path())).unwrap();
        let groups = host::iommu_groups(dir.path(), "intel");
        (devices, groups)
    }

    #[test]
    fn a_gpu_brings_its_audio_function() {
        let (devices, groups) = host();
        let p = plan("win11", &["0000:02:00.0".into()], &devices, &groups).unwrap();
        let addresses: Vec<_> = p.devices.iter().map(|d| d.address.as_str()).collect();
        assert_eq!(addresses, ["0000:02:00.0", "0000:02:00.1"]);
        assert_eq!(p.added, ["0000:02:00.1"]);
        assert!(p.warnings.iter().any(|w| w.contains("comes along")));
        assert!(p.warnings.iter().any(|w| w.contains("GPU's own driver")));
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
    fn the_console_gpu_is_allowed_with_a_warning() {
        let (devices, groups) = host();
        let p = plan("x", &["0000:00:02.0".into()], &devices, &groups).unwrap();
        assert!(p.warnings.iter().any(|w| w.contains("screen stays dark")));
        assert!(p.console_loss);
        assert!(
            !plan("x", &["0000:02:00.0".into()], &devices, &groups)
                .unwrap()
                .console_loss
        );
    }

    /// A card whose second function sits in another group brings that
    /// group along, and a host device in it refuses the whole plan.
    #[test]
    fn companions_bring_their_own_groups() {
        let (mut devices, groups) = host();
        let mut groups = groups.unwrap();
        // Split the GPU's audio into its own group 15, shared with the NIC.
        for g in &mut groups {
            g.devices.retain(|d| d != "0000:02:00.1");
            if g.id == 13 {
                g.devices.push("0000:02:00.1".into());
            }
        }
        for d in &mut devices {
            if d.address == "0000:02:00.1" {
                d.iommu_group = Some(13);
            }
        }
        let e = plan("win11", &["0000:02:00.0".into()], &devices, &Ok(groups)).unwrap_err();
        assert_eq!(e.0, "passthrough-refused");
        assert!(e.1.contains("network"), "{}", e.1);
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
        let mut moved = p.devices.clone();
        moved[0].device_id = "1111".into();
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

    #[test]
    fn sriov_vf_does_not_pull_parent_pf_or_cause_console_loss() {
        let (mut devices, groups) = host();
        let mut groups = groups.unwrap();
        // Add an SR-IOV VF on the same PCI slot (0000:00:02.1) in its own IOMMU group 20.
        devices.push(PciDevice {
            address: "0000:00:02.1".into(),
            vendor_id: "8086".into(),
            device_id: "4692".into(),
            vendor: "Intel Corporation".into(),
            name: "AlderLake-S GT1 VF".into(),
            kind: PciKind::Gpu,
            driver: "vfio-pci".into(),
            iommu_group: Some(20),
            host_use: None,
            used_by: vec![],
            boot_vga: false,
            physfn: Some("0000:00:02.0".into()),
            sharing: None,
        });
        groups.push(IommuGroup {
            id: 20,
            devices: vec!["0000:00:02.1".into()],
        });
        let p = plan("linux-vm", &["0000:00:02.1".into()], &devices, &Ok(groups)).unwrap();
        assert_eq!(p.devices.len(), 1);
        assert_eq!(p.devices[0].address, "0000:00:02.1");
        assert!(p.added.is_empty());
        assert!(!p.console_loss);
    }
}
