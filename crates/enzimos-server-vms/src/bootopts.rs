//! Boot options for passthrough: the kernel command line parameters the
//! server manages, and the files that make `vfio-pci` claim devices before
//! any host driver.
//!
//! The command line is `/etc/kernel/cmdline`, which the signed kernel image
//! embeds; changing it means rebuilding the initramfs and image (`mkinitcpio
//! -P`), which signs it with the server's owner key. Devices are bound by
//! their slot with udev rules that set `driver_override`, so one of two
//! identical cards can stay with the host. The rules and the `vfio-pci`
//! module go into the initramfs, so they act before the host's GPU driver
//! loads.

use std::collections::BTreeSet;

use enzimos_server_protocol::{BootOptions, GpuSharingKind, PciDevice, SriovVfConfig, VmPci};

use crate::{Problem, igd, problem};

/// The command line the signed kernel image is built from.
pub const CMDLINE: &str = "/etc/kernel/cmdline";
/// The udev rules that hand devices to vfio-pci.
pub const UDEV_RULES: &str = "/etc/udev/rules.d/10-enzimos-server-vfio.rules";
/// The udev rules that configure SR-IOV virtual functions at boot and bind
/// them to vfio-pci.
pub const SRIOV_UDEV_RULES: &str = "/etc/udev/rules.d/11-enzimos-server-sriov.rules";
/// Puts the vfio modules and the rules into the initramfs.
pub const MKINITCPIO_CONF: &str = "/etc/mkinitcpio.conf.d/enzimos-server-vfio.conf";

/// Parameter names this module owns; any other parameter is left alone.
const MANAGED: &[&str] = &[
    "isolcpus",
    "nohz_full",
    "rcu_nocbs",
    "irqaffinity",
    "pcie_acs_override",
    "intel_iommu",
    "iommu",
    "i915.enable_guc",
    "i915.max_vfs",
    "i915.enable_gvt",
    "xe.max_vfs",
    "vfio_pci.disable_idle_d3",
];

/// `2-5,8` for `[2, 3, 4, 5, 8]`.
pub fn cpu_list(cpus: &[u32]) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        parts.push(if start == end {
            start.to_string()
        } else {
            format!("{start}-{end}")
        });
        i += 1;
    }
    parts.join(",")
}

/// The CPUs in `2-5,8`, ignoring flags such as `domain,managed_irq,`.
pub fn parse_cpu_list(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in text.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>())
                && a <= b
                && b - a < 4096
            {
                out.extend(a..=b);
            }
        } else if let Ok(n) = part.parse() {
            out.push(n);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn key(token: &str) -> &str {
    token.split_once('=').map_or(token, |(k, _)| k)
}

/// What a command line asks for (without `vfio` and `sriov_vfs`, which live in udev rules).
pub fn parse_cmdline(cmdline: &str) -> BootOptions {
    let mut out = BootOptions {
        vfio: Vec::new(),
        isolated_cpus: Vec::new(),
        acs_override: false,
        iommu: false,
        sriov_vfs: Vec::new(),
        gvtg: false,
    };
    for token in cmdline.split_whitespace() {
        match token.split_once('=') {
            Some(("isolcpus", v)) => out.isolated_cpus = parse_cpu_list(v),
            Some(("pcie_acs_override", _)) => out.acs_override = true,
            Some(("iommu", "pt")) | Some(("intel_iommu", "on")) => out.iommu = true,
            Some(("i915.enable_gvt", "1")) => out.gvtg = true,
            _ => {}
        }
    }
    out
}

/// `current` with the managed parameters replaced by those `options` asks
/// for. `vendor` is `intel` or `amd`; `online` is every online CPU, so the
/// server's interrupts go to the CPUs it keeps.
pub fn apply_cmdline(current: &str, options: &BootOptions, vendor: &str, online: &[u32]) -> String {
    let mut tokens: Vec<String> = current
        .split_whitespace()
        .filter(|t| !MANAGED.contains(&key(t)))
        .map(String::from)
        .collect();
    let needs_iommu =
        options.iommu || options.gvtg || options.sriov_vfs.iter().any(|s| s.num_vfs > 0);
    if needs_iommu {
        if vendor == "intel" {
            tokens.push("intel_iommu=on".into());
        }
        tokens.push("iommu=pt".into());
    }
    if options.vfio.iter().any(|a| a == igd::ADDRESS) {
        // Built-in graphics forgets its state in the sleep that vfio puts
        // unused devices into between two runs of a VM.
        tokens.push("vfio_pci.disable_idle_d3=1".into());
    }
    let max_xe_vfs = options
        .sriov_vfs
        .iter()
        .filter(|s| s.num_vfs > 0 && s.driver == "xe")
        .map(|s| s.num_vfs)
        .max()
        .unwrap_or(0);
    if max_xe_vfs > 0 {
        tokens.push(format!("xe.max_vfs={max_xe_vfs}"));
    }
    if options.gvtg {
        tokens.push("i915.enable_gvt=1".into());
    }
    if options.acs_override {
        tokens.push("pcie_acs_override=downstream,multifunction".into());
    }
    if !options.isolated_cpus.is_empty() {
        let list = cpu_list(&options.isolated_cpus);
        tokens.push(format!("isolcpus=domain,managed_irq,{list}"));
        tokens.push(format!("nohz_full={list}"));
        tokens.push(format!("rcu_nocbs={list}"));
        let rest: Vec<u32> = online
            .iter()
            .copied()
            .filter(|c| !options.isolated_cpus.contains(c))
            .collect();
        if !rest.is_empty() {
            tokens.push(format!("irqaffinity={}", cpu_list(&rest)));
        }
    }
    tokens.join(" ")
}

/// Udev rules giving each device to vfio-pci, or `None` for none; built-in
/// graphics is only reserved (see [`igd`]). A rule matches the slot and the
/// vendor and device ids it had when chosen, so neither a different card in
/// that slot nor one that got its address loses its own driver. Drives have
/// no rule: at boot nothing tells the server's own ones apart.
pub fn udev_rules(devices: &[VmPci]) -> Option<String> {
    let mut out =
        String::from("# Written by enzimOS Server: devices given to virtual machines at boot.\n");
    let mut any = false;
    for d in devices {
        let Some(slot) = devpath(&d.path) else {
            continue;
        };
        any = true;
        let (vendor, device) = (&d.vendor_id, &d.device_id);
        let driver = if igd::is_igd(vendor, &d.address) {
            igd::RESERVED
        } else {
            "vfio-pci"
        };
        out.push_str(&format!(
            "ACTION==\"add\", SUBSYSTEM==\"pci\", DEVPATH==\"{slot}\", ATTR{{vendor}}==\"0x{vendor}\", ATTR{{device}}==\"0x{device}\", ATTR{{driver_override}}=\"{driver}\", RUN{{builtin}}+=\"kmod load vfio-pci\"\n"
        ));
    }
    any.then_some(out)
}

/// A `DEVPATH` pattern for a slot (`PciDevice::path`), whatever the numbers
/// of the buses behind its bridges.
fn devpath(path: &str) -> Option<String> {
    let mut out = String::from("/devices");
    let mut domain = "";
    let mut bus = "";
    for part in path.split('/') {
        if let Some(root) = part.strip_prefix("pci") {
            (domain, bus) = root.split_once(':')?;
            out.push_str(&format!("/{part}"));
        } else {
            out.push_str(&format!("/{domain}:{bus}:{part}"));
            bus = "[0-9a-f][0-9a-f]";
        }
    }
    (!domain.is_empty()).then_some(out)
}

/// The addresses the devices in rules written by [`udev_rules`] have now.
pub fn parse_udev_rules(text: &str, devices: &[PciDevice]) -> Vec<String> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            devices
                .iter()
                .find(|d| {
                    devpath(&d.path).is_some_and(|p| l.contains(&format!("\"{p}\"")))
                        && l.contains(&format!("\"0x{}\"", d.vendor_id))
                        && l.contains(&format!("\"0x{}\"", d.device_id))
                })
                .map(|d| d.address.clone())
        })
        .collect()
}

/// Whether `driver` is a safe kernel module name (no whitespace, newlines, or
/// udev rule metacharacters).
pub fn valid_driver_name(driver: &str) -> bool {
    !driver.is_empty()
        && driver.len() <= 64
        && driver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates `options.sriov_vfs` against the host's detected PCI devices and
/// normalises every entry's `driver` from the detected device (never trusting
/// a client-supplied driver string).
pub fn validate_sriov_boot_options(
    options: &mut BootOptions,
    devices: &[PciDevice],
) -> Result<(), Problem> {
    options.sriov_vfs.retain(|s| s.num_vfs > 0);
    let mut seen = BTreeSet::new();
    for s in &mut options.sriov_vfs {
        if !crate::names::valid_pci_address(&s.address) {
            return Err(problem(
                "request-invalid",
                format!("{} is not a PCI address", s.address),
            ));
        }
        if !seen.insert(s.address.clone()) {
            return Err(problem(
                "request-invalid",
                format!("{} is listed more than once in SR-IOV settings", s.address),
            ));
        }
        if options.vfio.contains(&s.address) {
            return Err(problem(
                "request-invalid",
                format!(
                    "{} cannot be both shared with SR-IOV and bound to vfio-pci at boot",
                    s.address
                ),
            ));
        }
        let dev = devices
            .iter()
            .find(|d| d.address == s.address)
            .ok_or_else(|| {
                problem(
                    "device-not-found",
                    format!("there is no PCI device {}", s.address),
                )
            })?;
        let sharing = dev.sharing.as_ref().ok_or_else(|| {
            problem(
                "request-invalid",
                format!("{} does not support SR-IOV GPU sharing", dev.name),
            )
        })?;
        if !matches!(
            sharing.kind,
            GpuSharingKind::IntelSriov | GpuSharingKind::AmdSriov
        ) || sharing.total_vfs == 0
        {
            return Err(problem(
                "request-invalid",
                format!("{} does not support SR-IOV virtual functions", dev.name),
            ));
        }
        if s.num_vfs > sharing.total_vfs {
            return Err(problem(
                "request-invalid",
                format!(
                    "{} supports at most {} virtual GPUs",
                    dev.name, sharing.total_vfs
                ),
            ));
        }
        // Always take the driver from the detected host device, never the client.
        s.driver = if valid_driver_name(&dev.driver) {
            dev.driver.clone()
        } else {
            String::new()
        };
    }
    Ok(())
}

/// Udev rules that set `sriov_drivers_autoprobe=0` and `sriov_numvfs` at boot
/// for each shared physical GPU, and bind the resulting VFs to `vfio-pci`.
pub fn sriov_udev_rules(configs: &[SriovVfConfig]) -> Option<String> {
    let active: Vec<&SriovVfConfig> = configs
        .iter()
        .filter(|c| c.num_vfs > 0 && crate::names::valid_pci_address(&c.address))
        .collect();
    if active.is_empty() {
        return None;
    }
    let mut out =
        String::from("# Written by enzimOS Server: SR-IOV virtual GPUs created at boot for VMs.\n");
    for c in active {
        let driver_comment = if valid_driver_name(&c.driver) {
            c.driver.as_str()
        } else {
            "i915"
        };
        out.push_str(&format!(
            "# pf={} driver={} num_vfs={}\n",
            c.address, driver_comment, c.num_vfs
        ));
        out.push_str(&format!(
            "ACTION==\"add|bind\", SUBSYSTEM==\"pci\", KERNEL==\"{}\", ATTR{{sriov_drivers_autoprobe}}=\"0\", ATTR{{sriov_numvfs}}=\"{}\"\n",
            c.address, c.num_vfs
        ));
        out.push_str(&format!(
            "ACTION==\"add\", SUBSYSTEM==\"pci\", ATTRS{{physfn/uevent}}==\"*PCI_SLOT_NAME={}*\", ATTR{{driver_override}}=\"vfio-pci\", RUN{{builtin}}+=\"kmod load vfio-pci\"\n",
            c.address
        ));
    }
    Some(out)
}

/// Parses SR-IOV configurations written by [`sriov_udev_rules`].
pub fn parse_sriov_udev_rules(text: &str) -> Vec<SriovVfConfig> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("# pf=") else {
            continue;
        };
        let mut address = String::new();
        let mut driver = String::new();
        let mut num_vfs = 0u32;
        for part in rest.split_whitespace() {
            if let Some((k, v)) = part.split_once('=') {
                match k {
                    "driver" => driver = v.to_owned(),
                    "num_vfs" => num_vfs = v.parse().unwrap_or(0),
                    _ => {}
                }
            } else if address.is_empty() {
                address = part.to_owned();
            }
        }
        if crate::names::valid_pci_address(&address) && num_vfs > 0 {
            out.push(SriovVfConfig {
                address,
                num_vfs,
                driver,
            });
        }
    }
    out
}

/// The initramfs part: vfio modules early, and only the udev rule files that
/// were actually written.
pub fn mkinitcpio_conf(has_vfio: bool, has_sriov: bool) -> Option<String> {
    let mut files = Vec::new();
    if has_vfio {
        files.push(UDEV_RULES);
    }
    if has_sriov {
        files.push(SRIOV_UDEV_RULES);
    }
    if files.is_empty() {
        return None;
    }
    Some(format!(
        "# Written by enzimOS Server: vfio-pci claims devices given to virtual machines\n# before their own drivers load.\nMODULES+=(vfio_pci vfio vfio_iommu_type1)\nFILES+=({})\n",
        files.join(" ")
    ))
}

/// Whether the running kernel carries the ACS override patch. Mainline and
/// LTS kernels do not; the zen kernel does.
pub fn acs_override_supported(kernel_release: &str) -> bool {
    kernel_release.contains("-zen")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str =
        "rd.luks.name=abc=enzimos-root root=/dev/mapper/enzimos-root rootflags=subvol=@ rw quiet";

    #[test]
    fn command_line_round_trip_keeps_other_parameters() {
        let options = BootOptions {
            vfio: vec![],
            isolated_cpus: vec![2, 3, 6, 7],
            acs_override: true,
            iommu: true,
            sriov_vfs: vec![],
            gvtg: false,
        };
        let line = apply_cmdline(BASE, &options, "intel", &[0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(line.starts_with(BASE), "{line}");
        assert!(line.contains(" intel_iommu=on iommu=pt "));
        assert!(line.contains("pcie_acs_override=downstream,multifunction"));
        assert!(line.contains("isolcpus=domain,managed_irq,2-3,6-7 nohz_full=2-3,6-7 rcu_nocbs=2-3,6-7 irqaffinity=0-1,4-5"));
        let parsed = parse_cmdline(&line);
        assert_eq!(parsed, options);
        // Turning everything off returns the original line.
        let off = BootOptions {
            vfio: vec![],
            isolated_cpus: vec![],
            acs_override: false,
            iommu: false,
            sriov_vfs: vec![],
            gvtg: false,
        };
        assert_eq!(apply_cmdline(&line, &off, "intel", &[]), BASE);
        // AMD turns the IOMMU on by itself; only passthrough mode is set.
        let amd = apply_cmdline(BASE, &BootOptions { iommu: true, ..off }, "amd", &[]);
        assert!(amd.ends_with(" iommu=pt") && !amd.contains("intel_iommu"));
    }

    #[test]
    fn a_boot_rule_follows_the_slot_and_not_the_address() {
        use crate::host::{self, HostUses, PciNames};
        let dir = tempfile::tempdir().unwrap();
        // The same slot before and after a card in front of it moved the bus numbers.
        let at = |bus: &str| {
            let _ = std::fs::remove_dir_all(dir.path().join("sys"));
            for (a, slot) in [(bus, "1c.0"), ("02", "1b.4")] {
                let real = format!("sys/devices/pci0000:00/0000:00:{slot}/0000:{a}:00.0");
                for (f, v) in [
                    ("vendor", "0x10de"),
                    ("device", "0x2504"),
                    ("class", "0x030000"),
                ] {
                    host::fixture::write(dir.path(), &format!("{real}/{f}"), v);
                }
                let link = format!("sys/bus/pci/devices/0000:{a}:00.0");
                host::fixture::link(dir.path(), &link, &format!("../../../../{real}"));
            }
            host::pci_devices(
                dir.path(),
                &HostUses::default(),
                &PciNames::load(dir.path()),
            )
            .unwrap()
        };
        let before = at("03");
        let chosen = before.iter().find(|d| d.address == "0000:03:00.0").unwrap();
        assert_eq!(chosen.path, "pci0000:00/1c.0/00.0");
        let rules = udev_rules(&[VmPci {
            address: chosen.address.clone(),
            vendor_id: chosen.vendor_id.clone(),
            device_id: chosen.device_id.clone(),
            name: String::new(),
            rom: String::new(),
            rom_sha256: String::new(),
            path: chosen.path.clone(),
            serial: String::new(),
        }])
        .unwrap();
        assert!(
            rules.contains(
                "DEVPATH==\"/devices/pci0000:00/0000:00:1c.0/0000:[0-9a-f][0-9a-f]:00.0\""
            )
        );
        assert_eq!(parse_udev_rules(&rules, &before), ["0000:03:00.0"]);
        assert_eq!(parse_udev_rules(&rules, &at("04")), ["0000:04:00.0"]);
    }

    #[test]
    fn sriov_validation_blocks_injection_duplicates_vfio_overlap_and_bad_kinds() {
        use enzimos_server_protocol::{GpuSharingInfo, PciKind};
        let mk_gpu = |addr: &str, driver: &str, kind: GpuSharingKind, total_vfs: u32| PciDevice {
            address: addr.into(),
            vendor_id: "8086".into(),
            device_id: "4680".into(),
            vendor: "Intel".into(),
            name: "Intel GPU".into(),
            kind: PciKind::Gpu,
            driver: driver.into(),
            iommu_group: Some(0),
            host_use: None,
            used_by: vec![],
            path: String::new(),
            serial: String::new(),
            boot_vga: true,
            physfn: None,
            sharing: Some(GpuSharingInfo {
                kind,
                family: "Intel".into(),
                total_vfs,
                active_vfs: 0,
                configured_vfs: 0,
                ready: true,
                note: String::new(),
                mdev_types: vec![],
                vf_addresses: vec![],
            }),
        };
        let devs = vec![
            mk_gpu("0000:00:02.0", "i915", GpuSharingKind::IntelSriov, 4),
            mk_gpu("0000:00:03.0", "i915", GpuSharingKind::IntelGvtg, 0),
        ];

        // Client-supplied driver newline injection is overwritten by detected driver.
        let mut opts = BootOptions {
            vfio: vec![],
            isolated_cpus: vec![],
            acs_override: false,
            iommu: true,
            sriov_vfs: vec![SriovVfConfig {
                address: "0000:00:02.0".into(),
                num_vfs: 2,
                driver: "i915\nACTION==\"add\", RUN+=\"/bin/pwn\"".into(),
            }],
            gvtg: false,
        };
        validate_sriov_boot_options(&mut opts, &devs).unwrap();
        assert_eq!(opts.sriov_vfs[0].driver, "i915");
        let rules = sriov_udev_rules(&opts.sriov_vfs).unwrap();
        assert!(!rules.contains("/bin/pwn"));

        // num_vfs > total_vfs (4) is rejected even though <= 7.
        opts.sriov_vfs[0].num_vfs = 5;
        assert!(validate_sriov_boot_options(&mut opts, &devs).is_err());

        // Duplicate PF is rejected.
        opts.sriov_vfs[0].num_vfs = 2;
        opts.sriov_vfs.push(opts.sriov_vfs[0].clone());
        assert!(validate_sriov_boot_options(&mut opts, &devs).is_err());

        // PF also in options.vfio is rejected.
        opts.sriov_vfs.truncate(1);
        opts.vfio = vec!["0000:00:02.0".into()];
        assert!(validate_sriov_boot_options(&mut opts, &devs).is_err());

        // GVT-g device (not SR-IOV, total_vfs=0) is rejected for sriov_vfs.
        opts.vfio.clear();
        opts.sriov_vfs[0].address = "0000:00:03.0".into();
        assert!(validate_sriov_boot_options(&mut opts, &devs).is_err());
    }
}
