//! Virtual GPU sharing (Intel SR-IOV, Intel GVT-g, NVIDIA vGPU, AMD MxGPU)
//! and 3D graphics acceleration (virtio-gpu VirGL / Venus) detection.
//!
//! Everything here is pure and reads from a root directory (`/` in production,
//! a synthetic sysfs tree in unit tests).

use std::collections::BTreeMap;
use std::path::Path;

use enzimos_server_protocol::{
    GpuSharingInfo, GpuSharingKind, HostGraphics, HostRenderNode, MdevType, PciDevice, PciKind,
    SriovVfConfig,
};

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

fn dir_entries(dir: impl AsRef<Path>) -> Vec<String> {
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

fn link_name(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_link(path)
        .ok()
        .and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// Classification of an Intel GPU by PCI device ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelGpuFamily {
    /// Gen12+ / Xe family supporting SR-IOV virtual functions.
    Sriov {
        name: &'static str,
        default_max_vfs: u32,
    },
    /// Legacy Gen8–Gen9.5 family supporting Intel GVT-g mediated devices.
    Gvtg { name: &'static str },
}

/// Classifies an Intel GPU (`vendor_id == "8086"`) from its 4-hex-digit PCI
/// device ID. Returns `None` for older or unknown Intel GPUs.
pub fn classify_intel_gpu(device_id: &str) -> Option<IntelGpuFamily> {
    let id = u16::from_str_radix(device_id.trim_start_matches("0x"), 16).ok()?;
    match id {
        // Gen12+ / Xe SR-IOV capable families:
        // Tiger Lake (Gen12)
        0x9a40..=0x9a7f => Some(IntelGpuFamily::Sriov {
            name: "Intel Tiger Lake (Gen12)",
            default_max_vfs: 7,
        }),
        // Rocket Lake (Gen12)
        0x4c80..=0x4c9f => Some(IntelGpuFamily::Sriov {
            name: "Intel Rocket Lake (Gen12)",
            default_max_vfs: 7,
        }),
        // Alder Lake (Gen12)
        0x4680..=0x46ff => Some(IntelGpuFamily::Sriov {
            name: "Intel Alder Lake (Gen12)",
            default_max_vfs: 7,
        }),
        // Raptor Lake (Gen12)
        0xa780..=0xa7ff => Some(IntelGpuFamily::Sriov {
            name: "Intel Raptor Lake (Gen12)",
            default_max_vfs: 7,
        }),
        // Meteor Lake / Arrow Lake (Xe-LPG)
        0x7d40..=0x7dff => Some(IntelGpuFamily::Sriov {
            name: "Intel Meteor/Arrow Lake (Xe)",
            default_max_vfs: 7,
        }),
        // Lunar Lake (Xe2)
        0x6420..=0x64ff => Some(IntelGpuFamily::Sriov {
            name: "Intel Lunar Lake (Xe2)",
            default_max_vfs: 7,
        }),
        // Battlemage (Xe2 discrete / Arc B-series)
        0xe200..=0xe2ff => Some(IntelGpuFamily::Sriov {
            name: "Intel Battlemage (Xe2)",
            default_max_vfs: 7,
        }),
        // Alchemist / Arc A-series (DG2)
        0x5690..=0x56cf | 0x4f80..=0x4f8f => Some(IntelGpuFamily::Sriov {
            name: "Intel Arc Alchemist (Xe)",
            default_max_vfs: 7,
        }),
        // Legacy Gen8–Gen9.5 GVT-g families (Broadwell through Comet Lake):
        // Broadwell (Gen8)
        0x1600..=0x163f => Some(IntelGpuFamily::Gvtg {
            name: "Intel Broadwell (Gen8)",
        }),
        // Skylake (Gen9)
        0x1900..=0x193f => Some(IntelGpuFamily::Gvtg {
            name: "Intel Skylake (Gen9)",
        }),
        // Kaby Lake (Gen9.5)
        0x5900..=0x593f => Some(IntelGpuFamily::Gvtg {
            name: "Intel Kaby Lake (Gen9.5)",
        }),
        // Coffee Lake / Amber Lake / Whiskey Lake (Gen9.5)
        0x3e90..=0x3eff | 0x87c0..=0x87cf => Some(IntelGpuFamily::Gvtg {
            name: "Intel Coffee Lake (Gen9.5)",
        }),
        // Comet Lake (Gen9.5)
        0x9b20..=0x9bff => Some(IntelGpuFamily::Gvtg {
            name: "Intel Comet Lake (Gen9.5)",
        }),
        _ => None,
    }
}

/// Reads mediated device types exposed under
/// `<sysfs_pci_device>/mdev_supported_types/`.
pub fn read_mdev_types(device_dir: &Path) -> Vec<MdevType> {
    let dir = device_dir.join("mdev_supported_types");
    dir_entries(&dir)
        .into_iter()
        .filter_map(|name| {
            let base = dir.join(&name);
            if !base.is_dir() {
                return None;
            }
            let available = read_trimmed(base.join("available_instances"))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let description = read_trimmed(base.join("description")).unwrap_or_default();
            let device_api =
                read_trimmed(base.join("device_api")).unwrap_or_else(|| "vfio-pci".into());
            Some(MdevType {
                name,
                description,
                available,
                device_api,
            })
        })
        .collect()
}

/// Inspects a single physical GPU in sysfs and populates its `GpuSharingInfo`
/// if it supports SR-IOV, GVT-g, NVIDIA vGPU, or AMD MxGPU.
pub fn detect_gpu_sharing(
    root: &Path,
    dev: &PciDevice,
    configured_sriov: &[SriovVfConfig],
    vf_map: &BTreeMap<String, Vec<String>>,
) -> Option<GpuSharingInfo> {
    if dev.kind != PciKind::Gpu || dev.physfn.is_some() {
        return None;
    }
    let base = root.join("sys/bus/pci/devices").join(&dev.address);
    let total_vfs = read_trimmed(base.join("sriov_totalvfs"))
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    let active_vfs = read_trimmed(base.join("sriov_numvfs"))
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    let configured_vfs = configured_sriov
        .iter()
        .find(|s| s.address == dev.address)
        .map(|s| s.num_vfs)
        .unwrap_or(0);
    let mdev_types = read_mdev_types(&base);
    let vf_addresses = vf_map.get(&dev.address).cloned().unwrap_or_default();

    // 1. Intel GPUs: SR-IOV (Gen12+ / Xe) or legacy GVT-g (Gen8–Gen9.5).
    if dev.vendor_id == "8086" {
        // If sysfs already exposes SR-IOV VFs, always report IntelSriov even
        // for newer device IDs not yet in our table.
        if total_vfs > 0 {
            let family = match classify_intel_gpu(&dev.device_id) {
                Some(IntelGpuFamily::Sriov { name, .. }) => name.to_owned(),
                _ => "Intel GPU (SR-IOV)".to_owned(),
            };
            let note = if active_vfs > 0 {
                format!(
                    "{active_vfs} of {total_vfs} virtual GPUs active. Assign one per VM while the server keeps its own display."
                )
            } else {
                format!(
                    "SR-IOV is ready (up to {total_vfs} virtual GPUs). Choose how many virtual GPUs to create so VMs can share this GPU."
                )
            };
            return Some(GpuSharingInfo {
                kind: GpuSharingKind::IntelSriov,
                family,
                total_vfs,
                active_vfs,
                configured_vfs,
                ready: true,
                note,
                mdev_types: Vec::new(),
                vf_addresses,
            });
        }
        // Check GVT-g mediated types exposed right now.
        if mdev_types.iter().any(|m| m.name.starts_with("i915-GVTg")) {
            let family = match classify_intel_gpu(&dev.device_id) {
                Some(IntelGpuFamily::Gvtg { name }) => name.to_owned(),
                _ => "Intel GPU (GVT-g)".to_owned(),
            };
            return Some(GpuSharingInfo {
                kind: GpuSharingKind::IntelGvtg,
                family,
                total_vfs: 0,
                active_vfs: 0,
                configured_vfs: 0,
                ready: true,
                note: "Intel GVT-g is active. Assign a mediated virtual GPU profile to each VM."
                    .into(),
                mdev_types,
                vf_addresses: Vec::new(),
            });
        }
        // Not yet active in sysfs, but known Intel family that can be enabled
        // via kernel parameters and a restart.
        match classify_intel_gpu(&dev.device_id) {
            Some(IntelGpuFamily::Sriov {
                name,
                default_max_vfs,
            }) => {
                let driver_hint = if dev.driver == "xe" {
                    "xe.max_vfs"
                } else {
                    "i915.enable_guc=3 and i915.max_vfs (requires SR-IOV-capable i915/xe kernel driver)"
                };
                return Some(GpuSharingInfo {
                    kind: GpuSharingKind::IntelSriov,
                    family: name.to_owned(),
                    total_vfs: default_max_vfs,
                    active_vfs: 0,
                    configured_vfs,
                    ready: false,
                    note: format!(
                        "Supports up to {default_max_vfs} virtual GPUs via SR-IOV. Enable sharing to configure {driver_hint} and restart."
                    ),
                    mdev_types: Vec::new(),
                    vf_addresses: Vec::new(),
                });
            }
            Some(IntelGpuFamily::Gvtg { name }) => {
                return Some(GpuSharingInfo {
                    kind: GpuSharingKind::IntelGvtg,
                    family: name.to_owned(),
                    total_vfs: 0,
                    active_vfs: 0,
                    configured_vfs: 0,
                    ready: false,
                    note: "Supports legacy Intel GVT-g virtual GPUs. Enable GVT-g (i915.enable_gvt=1) in boot options and restart.".into(),
                    mdev_types: Vec::new(),
                    vf_addresses: Vec::new(),
                });
            }
            None => return None,
        }
    }

    // 2. NVIDIA vGPU / mdev: shown ONLY when the host driver exposes mdev types.
    if dev.vendor_id == "10de" {
        let nvidia_mdevs: Vec<MdevType> = mdev_types
            .into_iter()
            .filter(|m| m.name.starts_with("nvidia-"))
            .collect();
        if !nvidia_mdevs.is_empty() {
            return Some(GpuSharingInfo {
                kind: GpuSharingKind::NvidiaVgpu,
                family: "NVIDIA vGPU".into(),
                total_vfs: 0,
                active_vfs: 0,
                configured_vfs: 0,
                ready: true,
                note: format!(
                    "NVIDIA vGPU driver exposes {} mediated profile(s). Assign a profile per VM.",
                    nvidia_mdevs.len()
                ),
                mdev_types: nvidia_mdevs,
                vf_addresses: Vec::new(),
            });
        }
        return None;
    }

    // 3. AMD SR-IOV (MxGPU): shown ONLY when the host driver exposes sriov_totalvfs > 0.
    if dev.vendor_id == "1002" && total_vfs > 0 {
        let note = if active_vfs > 0 {
            format!(
                "AMD MxGPU SR-IOV active: {active_vfs} of {total_vfs} virtual GPUs available."
            )
        } else {
            format!(
                "AMD MxGPU SR-IOV detected (up to {total_vfs} virtual GPUs). Choose how many virtual GPUs to create."
            )
        };
        return Some(GpuSharingInfo {
            kind: GpuSharingKind::AmdSriov,
            family: "AMD MxGPU (SR-IOV)".into(),
            total_vfs,
            active_vfs,
            configured_vfs,
            ready: true,
            note,
            mdev_types: Vec::new(),
            vf_addresses,
        });
    }

    None
}

/// Checks whether the host has a `libvirglrenderer` shared library installed.
fn has_virglrenderer(root: &Path) -> bool {
    for dir in [
        "usr/lib",
        "usr/lib64",
        "usr/lib/x86_64-linux-gnu",
        "lib/x86_64-linux-gnu",
    ] {
        if dir_entries(root.join(dir))
            .iter()
            .any(|f| f.starts_with("libvirglrenderer.so"))
        {
            return true;
        }
    }
    false
}

/// Checks whether a hardware Vulkan ICD JSON matching `driver` is installed.
fn has_vulkan_icd(root: &Path, driver: &str) -> bool {
    let icds = dir_entries(root.join("usr/share/vulkan/icd.d"));
    match driver {
        "i915" | "xe" => icds
            .iter()
            .any(|f| f.contains("intel") && f.ends_with(".json")),
        "amdgpu" | "radeon" => icds
            .iter()
            .any(|f| f.contains("radeon") && f.ends_with(".json")),
        "nvidia" | "nouveau" => icds
            .iter()
            .any(|f| (f.contains("nvidia") || f.contains("nouveau")) && f.ends_with(".json")),
        _ => false,
    }
}

/// Detects host 3D graphics (VirGL and Venus/Vulkan) capabilities from `/dev/dri`
/// and `/sys/class/drm`.
pub fn host_graphics(root: &Path, pci_devices: &[PciDevice]) -> HostGraphics {
    let drm_dir = root.join("sys/class/drm");
    let dev_dri = root.join("dev/dri");
    let virgl_lib = has_virglrenderer(root);
    let mut render_nodes = Vec::new();

    for entry in dir_entries(&drm_dir) {
        if !entry.starts_with("renderD") {
            continue;
        }
        let dev_path = dev_dri.join(&entry);
        // Require the character device node under /dev/dri when inspecting a
        // real system or a fixture that populates /dev/dri.
        if !dev_path.exists() {
            continue;
        }
        let node_sys = drm_dir.join(&entry).join("device");
        let driver = link_name(node_sys.join("driver")).unwrap_or_default();
        let target_name = link_name(&node_sys).unwrap_or_default();
        let pci_address = crate::names::valid_pci_address(&target_name).then_some(target_name);
        let hardware = pci_address.is_some()
            && !matches!(driver.as_str(), "" | "vgem" | "vkms" | "simpledrm");
        let name = if let Some(addr) = &pci_address {
            pci_devices
                .iter()
                .find(|d| &d.address == addr)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| format!("GPU at {addr}"))
        } else if driver == "vgem" || link_name(&node_sys).as_deref() == Some("vgem") {
            "Virtual GEM (software)".into()
        } else {
            entry.clone()
        };
        let virgl = hardware && virgl_lib;
        let venus = virgl && has_vulkan_icd(root, &driver);
        render_nodes.push(HostRenderNode {
            path: format!("/dev/dri/{entry}"),
            pci_address,
            name,
            driver: if driver.is_empty() && link_name(&node_sys).as_deref() == Some("vgem") {
                "vgem".into()
            } else {
                driver
            },
            hardware,
            virgl,
            venus,
        });
    }

    let default_node = render_nodes
        .iter()
        .find(|n| n.virgl)
        .or_else(|| render_nodes.iter().find(|n| n.hardware));
    let accel3d_available = render_nodes.iter().any(|n| n.virgl);
    let venus_available = render_nodes.iter().any(|n| n.venus);

    let problem = if accel3d_available {
        None
    } else if render_nodes.is_empty() {
        let vfio_gpus = pci_devices
            .iter()
            .filter(|d| d.kind == PciKind::Gpu && d.driver == "vfio-pci")
            .count();
        if vfio_gpus > 0 {
            Some("No host GPU render node (/dev/dri/renderD*) is available because the server's GPU is bound to vfio-pci for exclusive passthrough.".into())
        } else {
            Some("No GPU render node (/dev/dri/renderD*) was found on this server. 3D acceleration requires a host GPU with a Linux DRM driver.".into())
        }
    } else if !render_nodes.iter().any(|n| n.hardware) {
        Some("Only a software render node (vgem) was found, with no hardware GPU driver. 3D acceleration requires a physical GPU with a Linux DRM driver.".into())
    } else if !virgl_lib {
        Some("A hardware GPU render node was found, but virglrenderer is not installed on the host.".into())
    } else {
        Some("No usable hardware render node for VirGL 3D acceleration was found.".into())
    };

    let venus_problem = if venus_available {
        None
    } else if !accel3d_available {
        problem.clone()
    } else {
        Some("Vulkan (Venus) requires a matching host Vulkan ICD (for example mesa/vulkan-intel or vulkan-radeon) in /usr/share/vulkan/icd.d.".into())
    };

    HostGraphics {
        accel3d_available,
        venus_available,
        problem,
        venus_problem,
        default_render_node: default_node.map(|n| n.path.clone()),
        render_nodes,
    }
}

/// Counts how many physical GPUs (excluding SR-IOV VFs) exist on the host.
pub fn physical_gpu_count(devices: &[PciDevice]) -> usize {
    devices
        .iter()
        .filter(|d| d.kind == PciKind::Gpu && d.physfn.is_none())
        .count()
}

/// Returns true if `dev` is the host's only display GPU (`boot_vga` and no
/// other physical GPU exists).
pub fn is_only_display_gpu(dev: &PciDevice, devices: &[PciDevice]) -> bool {
    dev.kind == PciKind::Gpu && dev.boot_vga && physical_gpu_count(devices) <= 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::fixture::{link, write};

    fn gpu(addr: &str, vendor: &str, device: &str, driver: &str, boot_vga: bool) -> PciDevice {
        PciDevice {
            address: addr.into(),
            vendor_id: vendor.into(),
            device_id: device.into(),
            vendor: String::new(),
            name: format!("GPU {vendor}:{device}"),
            kind: PciKind::Gpu,
            driver: driver.into(),
            iommu_group: Some(0),
            host_use: boot_vga.then(|| "shows the server's own screen".into()),
            used_by: Vec::new(),
            boot_vga,
            physfn: None,
            sharing: None,
        }
    }

    #[test]
    fn intel_alder_lake_sriov_before_and_after_enable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dev = gpu("0000:00:02.0", "8086", "4680", "i915", true);
        write(root, "sys/bus/pci/devices/0000:00:02.0/vendor", "0x8086\n");

        // Before SR-IOV is enabled in kernel: detected as Gen12 SR-IOV capable, ready=false.
        let info = detect_gpu_sharing(root, &dev, &[], &BTreeMap::new()).unwrap();
        assert_eq!(info.kind, GpuSharingKind::IntelSriov);
        assert_eq!(info.total_vfs, 7);
        assert_eq!(info.active_vfs, 0);
        assert!(!info.ready);
        assert!(info.family.contains("Alder Lake"));

        // After SR-IOV is enabled in kernel with 4 active VFs:
        write(
            root,
            "sys/bus/pci/devices/0000:00:02.0/sriov_totalvfs",
            "7\n",
        );
        write(root, "sys/bus/pci/devices/0000:00:02.0/sriov_numvfs", "4\n");
        let mut vf_map = BTreeMap::new();
        vf_map.insert(
            "0000:00:02.0".into(),
            vec![
                "0000:00:02.1".into(),
                "0000:00:02.2".into(),
                "0000:00:02.3".into(),
                "0000:00:02.4".into(),
            ],
        );
        let cfg = vec![SriovVfConfig {
            address: "0000:00:02.0".into(),
            num_vfs: 4,
            driver: "i915".into(),
        }];
        let info = detect_gpu_sharing(root, &dev, &cfg, &vf_map).unwrap();
        assert!(info.ready);
        assert_eq!(info.active_vfs, 4);
        assert_eq!(info.configured_vfs, 4);
        assert_eq!(info.vf_addresses.len(), 4);
    }

    #[test]
    fn intel_battlemage_and_lunar_lake_xe_classified() {
        assert!(matches!(
            classify_intel_gpu("e20b"),
            Some(IntelGpuFamily::Sriov {
                name: "Intel Battlemage (Xe2)",
                ..
            })
        ));
        assert!(matches!(
            classify_intel_gpu("64a0"),
            Some(IntelGpuFamily::Sriov {
                name: "Intel Lunar Lake (Xe2)",
                ..
            })
        ));
        assert!(matches!(
            classify_intel_gpu("9a49"),
            Some(IntelGpuFamily::Sriov {
                name: "Intel Tiger Lake (Gen12)",
                ..
            })
        ));
    }

    #[test]
    fn intel_comet_lake_gvtg_detection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dev = gpu("0000:00:02.0", "8086", "9bc5", "i915", true);
        // Before enabling i915.enable_gvt=1:
        let info = detect_gpu_sharing(root, &dev, &[], &BTreeMap::new()).unwrap();
        assert_eq!(info.kind, GpuSharingKind::IntelGvtg);
        assert!(!info.ready);

        // With GVT-g mediated types exposed:
        write(
            root,
            "sys/bus/pci/devices/0000:00:02.0/mdev_supported_types/i915-GVTg_V5_4/available_instances",
            "2\n",
        );
        write(
            root,
            "sys/bus/pci/devices/0000:00:02.0/mdev_supported_types/i915-GVTg_V5_4/description",
            "low_gm_size: 128MB\nhigh_gm_size: 512MB\n",
        );
        write(
            root,
            "sys/bus/pci/devices/0000:00:02.0/mdev_supported_types/i915-GVTg_V5_4/device_api",
            "vfio-pci\n",
        );
        let info = detect_gpu_sharing(root, &dev, &[], &BTreeMap::new()).unwrap();
        assert_eq!(info.kind, GpuSharingKind::IntelGvtg);
        assert!(info.ready);
        assert_eq!(info.mdev_types.len(), 1);
        assert_eq!(info.mdev_types[0].name, "i915-GVTg_V5_4");
        assert_eq!(info.mdev_types[0].available, 2);
    }

    #[test]
    fn nvidia_and_amd_only_shown_when_driver_exposes_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nv = gpu("0000:02:00.0", "10de", "2504", "nvidia", false);
        let amd = gpu("0000:03:00.0", "1002", "73df", "amdgpu", false);
        assert!(detect_gpu_sharing(root, &nv, &[], &BTreeMap::new()).is_none());
        assert!(detect_gpu_sharing(root, &amd, &[], &BTreeMap::new()).is_none());

        // Expose NVIDIA vGPU mdev profile:
        write(
            root,
            "sys/bus/pci/devices/0000:02:00.0/mdev_supported_types/nvidia-256/available_instances",
            "4\n",
        );
        write(
            root,
            "sys/bus/pci/devices/0000:02:00.0/mdev_supported_types/nvidia-256/description",
            "num_heads=4, frl_config=60, framebuffer=4096M\n",
        );
        let info = detect_gpu_sharing(root, &nv, &[], &BTreeMap::new()).unwrap();
        assert_eq!(info.kind, GpuSharingKind::NvidiaVgpu);
        assert!(info.ready);
        assert_eq!(info.mdev_types[0].name, "nvidia-256");

        // Expose AMD MxGPU SR-IOV:
        write(
            root,
            "sys/bus/pci/devices/0000:03:00.0/sriov_totalvfs",
            "8\n",
        );
        write(root, "sys/bus/pci/devices/0000:03:00.0/sriov_numvfs", "2\n");
        let info = detect_gpu_sharing(root, &amd, &[], &BTreeMap::new()).unwrap();
        assert_eq!(info.kind, GpuSharingKind::AmdSriov);
        assert_eq!(info.total_vfs, 8);
        assert_eq!(info.active_vfs, 2);
        assert!(info.ready);
    }

    #[test]
    fn host_graphics_detects_virgl_venus_and_vgem_limits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pci = vec![gpu("0000:00:02.0", "8086", "4680", "i915", true)];

        // 1. No render nodes at all:
        let g = host_graphics(root, &pci);
        assert!(!g.accel3d_available);
        assert!(g.problem.unwrap().contains("renderD"));

        // 2. Only vgem software node:
        write(root, "dev/dri/renderD128", "");
        link(root, "sys/class/drm/renderD128/device", "../../../vgem");
        let g = host_graphics(root, &pci);
        assert!(!g.accel3d_available);
        assert_eq!(g.render_nodes.len(), 1);
        assert!(!g.render_nodes[0].hardware);
        assert!(g.problem.unwrap().contains("vgem"));

        // 3. Hardware Intel iGPU render node + libvirglrenderer + Intel Vulkan ICD:
        write(root, "dev/dri/renderD129", "");
        std::fs::create_dir_all(root.join("sys/devices/pci0000:00/0000:00:02.0")).unwrap();
        link(
            root,
            "sys/devices/pci0000:00/0000:00:02.0/driver",
            "../../../bus/pci/drivers/i915",
        );
        link(
            root,
            "sys/class/drm/renderD129/device",
            "../../../devices/pci0000:00/0000:00:02.0",
        );
        write(root, "usr/lib/libvirglrenderer.so.1", "");
        write(root, "usr/share/vulkan/icd.d/intel_icd.x86_64.json", "{}");
        let g = host_graphics(root, &pci);
        assert!(g.accel3d_available);
        assert!(g.venus_available);
        assert_eq!(g.default_render_node.as_deref(), Some("/dev/dri/renderD129"));
        assert!(g.problem.is_none());
        assert!(g.venus_problem.is_none());
    }
}
