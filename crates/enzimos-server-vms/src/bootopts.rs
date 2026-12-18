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

use enzimos_server_protocol::BootOptions;

/// The command line the signed kernel image is built from.
pub const CMDLINE: &str = "/etc/kernel/cmdline";
/// The udev rules that hand devices to vfio-pci.
pub const UDEV_RULES: &str = "/etc/udev/rules.d/10-enzimos-server-vfio.rules";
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

/// What a command line asks for (without `vfio`, which lives in udev rules).
pub fn parse_cmdline(cmdline: &str) -> BootOptions {
    let mut out = BootOptions {
        vfio: Vec::new(),
        isolated_cpus: Vec::new(),
        acs_override: false,
        iommu: false,
    };
    for token in cmdline.split_whitespace() {
        match token.split_once('=') {
            Some(("isolcpus", v)) => out.isolated_cpus = parse_cpu_list(v),
            Some(("pcie_acs_override", _)) => out.acs_override = true,
            Some(("iommu", "pt")) | Some(("intel_iommu", "on")) => out.iommu = true,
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
    if options.iommu {
        if vendor == "intel" {
            tokens.push("intel_iommu=on".into());
        }
        tokens.push("iommu=pt".into());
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

/// The initramfs part: vfio modules early, and the rules.
pub fn mkinitcpio_conf() -> String {
    format!(
        "# Written by enzimOS Server: vfio-pci claims devices given to virtual machines\n# before their own drivers load.\nMODULES+=(vfio_pci vfio vfio_iommu_type1)\nFILES+=({UDEV_RULES})\n"
    )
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
        };
        assert_eq!(apply_cmdline(&line, &off, "intel", &[]), BASE);
        // AMD turns the IOMMU on by itself; only passthrough mode is set.
        let amd = apply_cmdline(BASE, &BootOptions { iommu: true, ..off }, "amd", &[]);
        assert!(amd.ends_with(" iommu=pt") && !amd.contains("intel_iommu"));
    }

    #[test]
    fn udev_rules_round_trip() {
        assert_eq!(udev_rules(&[]), None);
        let id = |a: &str, d: &str| (a.to_owned(), "10de".to_owned(), d.to_owned());
        let rules = udev_rules(&[id("0000:02:00.0", "2504"), id("0000:02:00.1", "228e")]).unwrap();
        assert!(rules.contains("KERNEL==\"0000:02:00.0\", ATTR{vendor}==\"0x10de\", ATTR{device}==\"0x2504\", ATTR{driver_override}=\"vfio-pci\""));
        assert_eq!(parse_udev_rules(&rules), ["0000:02:00.0", "0000:02:00.1"]);
        assert!(
            mkinitcpio_conf().contains("FILES+=(/etc/udev/rules.d/10-enzimos-server-vfio.rules)")
        );
    }

    #[test]
    fn acs_needs_a_patched_kernel() {
        assert!(!acs_override_supported("6.18.68-1-lts"));
        assert!(acs_override_supported("6.18.9-zen1-1-zen"));
    }
}
