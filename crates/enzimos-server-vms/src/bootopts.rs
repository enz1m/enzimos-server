//! Boot options for passthrough: the kernel command line parameters the
//! server manages, and the files that make `vfio-pci` claim devices before
//! any host driver.
//!
//! The command line is `/etc/kernel/cmdline`, which the signed kernel image
//! embeds; changing it means rebuilding the initramfs and image (`mkinitcpio
//! -P`), which signs it with the server's owner key. Devices are bound by
//! address with udev rules that set `driver_override`, so one of two
//! identical cards can stay with the host. The rules and the `vfio-pci`
//! module go into the initramfs, so they act before the host's GPU driver
//! loads.

use std::collections::BTreeSet;

use enzimos_server_protocol::{BootOptions, GpuSharingKind, PciDevice, SriovVfConfig};

use crate::{Problem, problem};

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
    let max_i915_vfs = options
        .sriov_vfs
        .iter()
        .filter(|s| s.num_vfs > 0 && (s.driver == "i915" || s.driver.is_empty()))
        .map(|s| s.num_vfs)
        .max()
        .unwrap_or(0);
    if max_i915_vfs > 0 {
        tokens.push("i915.enable_guc=3".into());
        tokens.push(format!("i915.max_vfs={max_i915_vfs}"));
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

/// Udev rules giving each device to vfio-pci, or `None` for none. A rule
/// matches the address and the vendor and device ids it had when chosen, so
/// a different card moved into that slot keeps its own driver.
pub fn udev_rules(devices: &[(String, String, String)]) -> Option<String> {
    if devices.is_empty() {
        return None;
    }
    let mut out =
        String::from("# Written by enzimOS Server: devices given to virtual machines at boot.\n");
    for (address, vendor, device) in devices {
        out.push_str(&format!(
            "ACTION==\"add\", SUBSYSTEM==\"pci\", KERNEL==\"{address}\", ATTR{{vendor}}==\"0x{vendor}\", ATTR{{device}}==\"0x{device}\", ATTR{{driver_override}}=\"vfio-pci\", RUN{{builtin}}+=\"kmod load vfio-pci\"\n"
        ));
    }
    Some(out)
}

/// The addresses in rules written by [`udev_rules`].
pub fn parse_udev_rules(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let at = l.find("KERNEL==\"")? + 9;
            let rest = &l[at..];
            let a = &rest[..rest.find('"')?];
            crate::names::valid_pci_address(a).then(|| a.to_owned())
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
    let mut out = String::from(
        "# Written by enzimOS Server: SR-IOV virtual GPUs created at boot for VMs.\n",
    );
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
    fn cpu_lists() {
        assert_eq!(cpu_list(&[8, 2, 3, 4, 5]), "2-5,8");
        assert_eq!(cpu_list(&[1]), "1");
        assert_eq!(parse_cpu_list("domain,managed_irq,2-5,8"), [2, 3, 4, 5, 8]);
        assert_eq!(parse_cpu_list("9-2"), Vec::<u32>::new());
    }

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
    fn sriov_and_gvtg_cmdline_and_udev_rules() {
        let opts = BootOptions {
            vfio: vec![],
            isolated_cpus: vec![],
            acs_override: false,
            iommu: false,
            sriov_vfs: vec![SriovVfConfig {
                address: "0000:00:02.0".into(),
                num_vfs: 4,
                driver: "i915".into(),
            }],
            gvtg: false,
        };
        let line = apply_cmdline(BASE, &opts, "intel", &[]);
        assert!(line.contains("intel_iommu=on iommu=pt"));
        assert!(line.contains("i915.enable_guc=3 i915.max_vfs=4"));
        let rules = sriov_udev_rules(&opts.sriov_vfs).unwrap();
        assert!(rules.contains("ATTR{sriov_numvfs}=\"4\""));
        assert!(rules.contains("ATTR{sriov_drivers_autoprobe}=\"0\""));
        assert_eq!(parse_sriov_udev_rules(&rules), opts.sriov_vfs);

        let gvt = BootOptions {
            gvtg: true,
            sriov_vfs: vec![],
            ..opts
        };
        let gvt_line = apply_cmdline(BASE, &gvt, "intel", &[]);
        assert!(gvt_line.contains("i915.enable_gvt=1"));
        assert!(parse_cmdline(&gvt_line).gvtg);
    }

    #[test]
    fn udev_rules_round_trip() {
        assert_eq!(udev_rules(&[]), None);
        let id = |a: &str, d: &str| (a.to_owned(), "10de".to_owned(), d.to_owned());
        let rules = udev_rules(&[id("0000:02:00.0", "2504"), id("0000:02:00.1", "228e")]).unwrap();
        assert!(rules.contains("KERNEL==\"0000:02:00.0\", ATTR{vendor}==\"0x10de\", ATTR{device}==\"0x2504\", ATTR{driver_override}=\"vfio-pci\""));
        assert_eq!(parse_udev_rules(&rules), ["0000:02:00.0", "0000:02:00.1"]);
        assert!(
            mkinitcpio_conf(true, false)
                .unwrap()
                .contains("FILES+=(/etc/udev/rules.d/10-enzimos-server-vfio.rules)")
        );
        // SR-IOV-only must NOT reference the absent 10-vfio rules file.
        let sriov_only = mkinitcpio_conf(false, true).unwrap();
        assert!(sriov_only.contains("FILES+=(/etc/udev/rules.d/11-enzimos-server-sriov.rules)"));
        assert!(!sriov_only.contains("10-enzimos-server-vfio.rules"));
        // Both written -> both listed; neither -> None.
        let both = mkinitcpio_conf(true, true).unwrap();
        assert!(both.contains("10-enzimos-server-vfio.rules") && both.contains("11-enzimos-server-sriov.rules"));
        assert_eq!(mkinitcpio_conf(false, false), None);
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

    #[test]
    fn acs_needs_a_patched_kernel() {
        assert!(!acs_override_supported("6.18.68-1-lts"));
        assert!(acs_override_supported("6.18.9-zen1-1-zen"));
    }
}
