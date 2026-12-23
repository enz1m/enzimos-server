//! Hardware detection, backend recommendation, and GGUF header probing for
//! Local AI.
//!
//! Prefers calling `/usr/bin/enzimos-inference-probe --hardware` (reusing the
//! desktop inference service's detection directly) and falls back to reading
//! Linux sysfs/procfs and `nvidia-smi` directly when the probe binary is not
//! installed.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufReader, Read};
use std::path::Path;

use enzimos_server_protocol::{
    AiBackendDecision, AiCpuInfo, AiGpuDevice, AiHardware, AiNpuDevice, AiRuntimeStatus,
};

const RUNTIMES_DIR: &str = "/usr/lib/enzimos-inference";
const UNIFIED_CARVEOUT_MAX_MIB: u64 = 2048;

const AI_CPU_FLAGS: [&str; 9] = [
    "avx2",
    "fma",
    "f16c",
    "avx512f",
    "avx512_vnni",
    "avx512_bf16",
    "amx_tile",
    "amx_int8",
    "amx_bf16",
];

/// Runs `/usr/bin/enzimos-inference-probe --hardware` when available, or probes
/// the host directly using the same rules.
pub fn detect_hardware() -> AiHardware {
    if let Some(hw) = probe_via_binary() {
        return hw;
    }
    detect_hardware_native(Path::new(RUNTIMES_DIR))
}

#[derive(serde::Deserialize)]
struct ProbeCpu {
    model: String,
    physical_cores: u32,
    logical_threads: u32,
    isa_tier: String,
    flags: Vec<String>,
    ram_total_mib: u64,
    ram_available_mib: u64,
}

#[derive(serde::Deserialize)]
struct ProbeGpu {
    index: u32,
    vendor: String,
    name: String,
    pci_slot: String,
    driver: String,
    discrete: bool,
    vram_total_mib: u64,
    vram_used_mib: u64,
    compute_capability: Option<String>,
    gfx_target: Option<String>,
    driver_version: Option<String>,
    supported_backends: Vec<String>,
}

#[derive(serde::Deserialize)]
struct ProbeNpu {
    vendor: String,
    name: String,
    driver: String,
    device_node: String,
    openvino_available: bool,
}

#[derive(serde::Deserialize)]
struct ProbeRuntime {
    id: String,
    installed: bool,
    available: bool,
    devices: Vec<String>,
}

#[derive(serde::Deserialize)]
struct ProbeInventory {
    cpu: ProbeCpu,
    gpus: Vec<ProbeGpu>,
    npus: Vec<ProbeNpu>,
    runtimes: Vec<ProbeRuntime>,
    multi_gpu: bool,
    total_discrete_vram_mib: u64,
}

fn probe_via_binary() -> Option<AiHardware> {
    let bin = Path::new("/usr/bin/enzimos-inference-probe");
    if !bin.is_file() {
        return None;
    }
    let output = std::process::Command::new(bin)
        .arg("--hardware")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let inv: ProbeInventory = serde_json::from_slice(&output.stdout).ok()?;
    Some(AiHardware {
        cpu: AiCpuInfo {
            model: inv.cpu.model,
            physical_cores: inv.cpu.physical_cores,
            logical_threads: inv.cpu.logical_threads,
            isa_tier: inv.cpu.isa_tier,
            flags: inv.cpu.flags,
            ram_total_mib: inv.cpu.ram_total_mib,
            ram_available_mib: inv.cpu.ram_available_mib,
        },
        gpus: inv
            .gpus
            .into_iter()
            .map(|g| AiGpuDevice {
                index: g.index,
                vendor: g.vendor,
                name: g.name,
                pci_slot: g.pci_slot,
                driver: g.driver,
                discrete: g.discrete,
                vram_total_mib: g.vram_total_mib,
                vram_used_mib: g.vram_used_mib,
                compute_capability: g.compute_capability,
                gfx_target: g.gfx_target,
                driver_version: g.driver_version,
                supported_backends: g.supported_backends,
            })
            .collect(),
        npus: inv
            .npus
            .into_iter()
            .map(|n| AiNpuDevice {
                vendor: n.vendor,
                name: n.name,
                driver: n.driver,
                device_node: n.device_node,
                openvino_available: n.openvino_available,
            })
            .collect(),
        runtimes: inv
            .runtimes
            .into_iter()
            .map(|r| AiRuntimeStatus {
                id: r.id,
                installed: r.installed,
                available: r.available,
                devices: r.devices,
            })
            .collect(),
        multi_gpu: inv.multi_gpu,
        total_discrete_vram_mib: inv.total_discrete_vram_mib,
    })
}

pub fn detect_hardware_native(runtimes_dir: &Path) -> AiHardware {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let cpu = parse_cpu_info(&cpuinfo, &meminfo);

    let mut gpus = Vec::new();
    let mut seen_slots = BTreeSet::new();

    if let Some(smi) = query_nvidia_smi() {
        for line in smi.lines() {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            if parts.len() < 6 {
                continue;
            }
            let Some(slot) = normalize_pci_slot(parts[1]) else {
                continue;
            };
            let Ok(vram_total_mib) = parts[4].parse::<u64>() else {
                continue;
            };
            let vram_used_mib = parts[5].parse::<u64>().unwrap_or(0).min(vram_total_mib);
            let cc = (!parts[3].is_empty() && parts[3] != "[N/A]").then(|| parts[3].to_owned());
            let driver_version = parts
                .get(6)
                .filter(|v| !v.is_empty() && **v != "[N/A]")
                .map(|v| (*v).to_owned());
            let mut supported = Vec::new();
            if cc
                .as_deref()
                .and_then(|s| s.split_once('.'))
                .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)))
                .is_some_and(|v| v >= (6, 0))
            {
                supported.push("cuda".to_owned());
            }
            supported.push("vulkan".to_owned());
            seen_slots.insert(slot.clone());
            gpus.push(AiGpuDevice {
                index: 0,
                vendor: "nvidia".to_owned(),
                name: parts[2].to_owned(),
                pci_slot: slot,
                driver: "nvidia".to_owned(),
                discrete: true,
                vram_total_mib,
                vram_used_mib,
                compute_capability: cc,
                gfx_target: None,
                driver_version,
                supported_backends: supported,
            });
        }
    }

    let kfd_nodes = read_kfd_nodes(Path::new("/sys"));
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| {
                n.strip_prefix("card")
                    .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect();
        names.sort();
        for name in names {
            let dev = Path::new("/sys/class/drm").join(&name).join("device");
            let read_str = |f: &str| {
                fs::read_to_string(dev.join(f))
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            };
            let read_mib = |f: &str| {
                read_str(f)
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|b| b / (1024 * 1024))
            };
            let uevent = fs::read_to_string(dev.join("uevent")).unwrap_or_default();
            let field = |k: &str| {
                uevent
                    .lines()
                    .find_map(|l| l.strip_prefix(k))
                    .unwrap_or_default()
                    .to_owned()
            };
            let slot = normalize_pci_slot(&field("PCI_SLOT_NAME=")).unwrap_or_default();
            if !slot.is_empty() && seen_slots.contains(&slot) {
                continue;
            }
            let vendor_hex = read_str("vendor").unwrap_or_default().to_ascii_lowercase();
            let vendor = match vendor_hex.as_str() {
                "0x10de" => "nvidia",
                "0x1002" => "amd",
                "0x8086" => "intel",
                _ => continue,
            };
            let driver = field("DRIVER=");
            let device_hex = read_str("device").unwrap_or_default();
            let vram = read_mib("mem_info_vram_total").or_else(|| read_mib("lmem_total_bytes"));
            let used = read_mib("mem_info_vram_used").unwrap_or(0);
            let discrete = vendor == "nvidia" || vram.is_some_and(|v| v > UNIFIED_CARVEOUT_MAX_MIB);
            let gfx_target = if vendor == "amd" && !slot.is_empty() {
                kfd_nodes
                    .iter()
                    .find(|n| n.pci_slot.as_deref() == Some(slot.as_str()))
                    .map(|n| n.gfx_target.clone())
            } else {
                None
            };
            let mut supported = Vec::new();
            match vendor {
                "nvidia" => {
                    if driver == "nvidia" {
                        supported.push("cuda".to_owned());
                        supported.push("vulkan".to_owned());
                    } else if driver == "nouveau" {
                        supported.push("vulkan".to_owned());
                    }
                }
                "amd" => {
                    if driver == "amdgpu" {
                        if gfx_target.as_deref().is_some_and(rocm_gfx_supported) {
                            supported.push("rocm".to_owned());
                        }
                        supported.push("vulkan".to_owned());
                    } else if driver == "radeon" {
                        supported.push("vulkan".to_owned());
                    }
                }
                "intel" if matches!(driver.as_str(), "xe" | "i915") => {
                    supported.push("sycl".to_owned());
                    supported.push("vulkan".to_owned());
                    supported.push("openvino".to_owned());
                }
                _ => {}
            }
            let product = read_str("product_name").unwrap_or_else(|| match vendor {
                "nvidia" => format!("NVIDIA GPU ({device_hex})"),
                "amd" if discrete => format!("AMD Radeon GPU ({device_hex})"),
                "amd" => format!("AMD Radeon Integrated ({device_hex})"),
                "intel" if discrete => format!("Intel Arc GPU ({device_hex})"),
                _ => format!("Intel Integrated Graphics ({device_hex})"),
            });
            if !slot.is_empty() {
                seen_slots.insert(slot.clone());
            }
            gpus.push(AiGpuDevice {
                index: 0,
                vendor: vendor.to_owned(),
                name: product,
                pci_slot: slot,
                driver,
                discrete,
                vram_total_mib: vram.unwrap_or(0),
                vram_used_mib: used,
                compute_capability: None,
                gfx_target,
                driver_version: None,
                supported_backends: supported,
            });
        }
    }

    gpus.sort_by(|a, b| {
        b.discrete
            .cmp(&a.discrete)
            .then_with(|| b.vram_total_mib.cmp(&a.vram_total_mib))
            .then_with(|| a.pci_slot.cmp(&b.pci_slot))
    });
    for (i, g) in gpus.iter_mut().enumerate() {
        g.index = i as u32;
    }

    let has_lib = |name: &str| {
        [
            "/usr/lib",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/local/lib",
            "/opt/rocm/lib",
            "/opt/rocm/lib64",
            "/opt/cuda/lib64",
            "/usr/local/cuda/lib64",
        ]
        .iter()
        .any(|dir| Path::new(dir).join(name).exists())
    };
    let has_ov_npu = has_lib("libopenvino_intel_npu_plugin.so");

    let mut npus = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/accel") {
        for entry in entries.flatten() {
            let node = entry.file_name().to_string_lossy().into_owned();
            if !node.starts_with("accel") {
                continue;
            }
            let dev = entry.path().join("device");
            let uevent = fs::read_to_string(dev.join("uevent")).unwrap_or_default();
            let driver = uevent
                .lines()
                .find_map(|l| l.strip_prefix("DRIVER="))
                .unwrap_or_default()
                .to_owned();
            let vendor_hex = fs::read_to_string(dev.join("vendor"))
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let vendor = match (vendor_hex.as_str(), driver.as_str()) {
                ("0x8086", _) | (_, "intel_vpu" | "ivpu") => "intel",
                ("0x1022" | "0x1002", _) | (_, "amdxdna") => "amd",
                _ => "other",
            };
            let name = match vendor {
                "intel" => "Intel AI Boost NPU".to_owned(),
                "amd" => "AMD Ryzen AI NPU".to_owned(),
                _ => format!("NPU ({driver})"),
            };
            npus.push(AiNpuDevice {
                vendor: vendor.to_owned(),
                name,
                driver,
                device_node: format!("/dev/accel/{node}"),
                openvino_available: vendor == "intel" && has_ov_npu,
            });
        }
    }

    let has_rt = |id: &str| runtimes_dir.join(id).join("llama-server").is_file();
    let devs_for = |id: &str, prefix: &str| -> Vec<String> {
        gpus.iter()
            .filter(|g| g.supported_backends.iter().any(|b| b == id))
            .map(|g| format!("{prefix}{}: {}", g.index, g.name))
            .collect()
    };
    let cuda_devs = devs_for("cuda", "CUDA");
    let rocm_devs = devs_for("rocm", "ROCm");
    let sycl_devs = devs_for("sycl", "SYCL");
    let vulkan_devs = devs_for("vulkan", "Vulkan");
    let ov_installed = runtimes_dir.join("openvino").is_dir() || has_lib("libopenvino_c.so");
    let ov_devs: Vec<String> = npus
        .iter()
        .filter(|n| n.vendor == "intel")
        .map(|n| format!("NPU: {}", n.name))
        .chain(
            gpus.iter()
                .filter(|g| g.vendor == "intel")
                .map(|g| format!("GPU: {}", g.name)),
        )
        .collect();

    let runtimes = vec![
        AiRuntimeStatus {
            id: "cuda".to_owned(),
            installed: has_rt("cuda"),
            available: has_rt("cuda") && !cuda_devs.is_empty() && has_lib("libcuda.so.1"),
            devices: cuda_devs,
        },
        AiRuntimeStatus {
            id: "rocm".to_owned(),
            installed: has_rt("rocm"),
            available: has_rt("rocm")
                && !rocm_devs.is_empty()
                && (has_lib("libamdhip64.so") || has_lib("libamdhip64.so.6")),
            devices: rocm_devs,
        },
        AiRuntimeStatus {
            id: "sycl".to_owned(),
            installed: has_rt("sycl"),
            available: has_rt("sycl") && !sycl_devs.is_empty() && has_lib("libze_intel_gpu.so.1"),
            devices: sycl_devs,
        },
        AiRuntimeStatus {
            id: "vulkan".to_owned(),
            installed: has_rt("vulkan"),
            available: has_rt("vulkan") && !vulkan_devs.is_empty() && has_lib("libvulkan.so.1"),
            devices: vulkan_devs,
        },
        AiRuntimeStatus {
            id: "openvino".to_owned(),
            installed: ov_installed,
            available: ov_installed && !ov_devs.is_empty(),
            devices: ov_devs,
        },
        AiRuntimeStatus {
            id: "cpu".to_owned(),
            installed: has_rt("cpu"),
            available: has_rt("cpu"),
            devices: vec![format!(
                "{} ({}, {} cores)",
                cpu.model,
                isa_label(&cpu.isa_tier),
                cpu.physical_cores
            )],
        },
    ];

    let discrete_count = gpus.iter().filter(|g| g.discrete).count();
    let total_discrete_vram_mib = gpus
        .iter()
        .filter(|g| g.discrete)
        .map(|g| g.vram_total_mib)
        .sum();

    AiHardware {
        cpu,
        gpus,
        npus,
        runtimes,
        multi_gpu: discrete_count > 1,
        total_discrete_vram_mib,
    }
}

pub fn isa_label(tier: &str) -> &'static str {
    match tier {
        "amx" => "AMX",
        "avx512" => "AVX-512",
        "avx2" => "AVX2",
        _ => "x86-64",
    }
}

fn format_gib(mib: u64) -> String {
    let tenths = (mib * 10 + 512) / 1024;
    format!("{}.{} GiB", tenths / 10, tenths % 10)
}

fn backend_label(id: &str) -> &'static str {
    match id {
        "cuda" => "CUDA",
        "rocm" => "ROCm",
        "sycl" => "SYCL",
        "vulkan" => "Vulkan",
        "openvino" => "OpenVINO",
        _ => "CPU",
    }
}

/// Recommends the fastest fitting backend for a model requiring `estimated_mib`,
/// honoring optional RAM/VRAM caps and a user override, and explaining the
/// decision in plain language.
pub fn recommend_backend(
    hw: &AiHardware,
    estimated_mib: u64,
    override_backend: Option<&str>,
    ram_cap_mib: Option<u64>,
    vram_cap_mib: Option<u64>,
) -> AiBackendDecision {
    let req = estimated_mib.max(512);
    let override_backend = override_backend.filter(|b| !b.is_empty() && *b != "auto");
    let rt_avail = |id: &str| hw.runtimes.iter().any(|r| r.id == id && r.available);
    let vram_cap = vram_cap_mib.filter(|&c| c > 0);
    let ram_cap = ram_cap_mib.filter(|&c| c > 0);

    let effective_vram = |raw_budget: u64| match vram_cap {
        Some(cap) => raw_budget.min(cap),
        None => raw_budget,
    };
    let effective_ram = |raw_budget: u64| match ram_cap {
        Some(cap) => raw_budget.min(cap),
        None => raw_budget,
    };

    if let Some(chosen) = override_backend {
        if chosen == "cpu" {
            return cpu_decision(hw, req, true, ram_cap);
        }
        let label = backend_label(chosen);
        let matching: Vec<&AiGpuDevice> = hw
            .gpus
            .iter()
            .filter(|g| g.supported_backends.iter().any(|b| b == chosen))
            .collect();
        if !rt_avail(chosen) || matching.is_empty() {
            return AiBackendDecision {
                backend: chosen.to_owned(),
                unit_label: format!("{label} (unavailable)"),
                multi_gpu_split: false,
                gpu_indices: Vec::new(),
                fits: false,
                fit_status: "insufficient".to_owned(),
                estimated_memory_mib: req,
                reason: format!(
                    "Manual override selected {label}, but no compatible GPU or runtime is available on this server."
                ),
                overridden: true,
            };
        }
        let discrete: Vec<&AiGpuDevice> = matching.iter().copied().filter(|g| g.discrete).collect();
        if let Some(best) = discrete.first() {
            let single_budget = effective_vram(best.vram_total_mib * 90 / 100);
            if single_budget >= req {
                return AiBackendDecision {
                    backend: chosen.to_owned(),
                    unit_label: format!("{} ({label})", best.name),
                    multi_gpu_split: false,
                    gpu_indices: vec![best.index],
                    fits: true,
                    fit_status: "vram".to_owned(),
                    estimated_memory_mib: req,
                    reason: format!(
                        "Manual override: running on {} with {label} ({} VRAM).",
                        best.name,
                        format_gib(best.vram_total_mib)
                    ),
                    overridden: true,
                };
            }
            let combined: u64 = discrete.iter().map(|g| g.vram_total_mib).sum();
            let combined_budget = effective_vram(combined * 88 / 100);
            let multi = discrete.len() > 1 && combined_budget >= req;
            return AiBackendDecision {
                backend: chosen.to_owned(),
                unit_label: if multi {
                    format!("{}× {} ({label} · Multi-GPU)", discrete.len(), best.name)
                } else {
                    format!("{} ({label})", best.name)
                },
                multi_gpu_split: multi,
                gpu_indices: if multi {
                    discrete.iter().map(|g| g.index).collect()
                } else {
                    vec![best.index]
                },
                fits: multi,
                fit_status: if multi {
                    "multi_gpu_vram"
                } else {
                    "insufficient"
                }
                .to_owned(),
                estimated_memory_mib: req,
                reason: if multi {
                    format!(
                        "Manual override: splitting layers across {} GPUs ({} combined VRAM) with {label}.",
                        discrete.len(),
                        format_gib(combined)
                    )
                } else if let Some(cap) = vram_cap.filter(|&c| c < best.vram_total_mib * 90 / 100) {
                    format!(
                        "Manual override: model needs {}, which exceeds the configured {} VRAM cap on {}.",
                        format_gib(req),
                        format_gib(cap),
                        best.name
                    )
                } else {
                    format!(
                        "Manual override: model needs {}, which exceeds {} VRAM on {}.",
                        format_gib(req),
                        format_gib(best.vram_total_mib),
                        best.name
                    )
                },
                overridden: true,
            };
        }
        let igpu = matching[0];
        let shared_budget = effective_ram(hw.cpu.ram_total_mib * 60 / 100);
        let fits = req <= shared_budget;
        return AiBackendDecision {
            backend: chosen.to_owned(),
            unit_label: format!("{} ({label})", igpu.name),
            multi_gpu_split: false,
            gpu_indices: vec![igpu.index],
            fits,
            fit_status: if fits {
                "shared_memory"
            } else {
                "insufficient"
            }
            .to_owned(),
            estimated_memory_mib: req,
            reason: if fits {
                format!(
                    "Manual override: running on integrated {} with {label}.",
                    igpu.name
                )
            } else {
                format!(
                    "Manual override: model needs {}, exceeding the {} shared-memory budget on {}.",
                    format_gib(req),
                    format_gib(shared_budget),
                    igpu.name
                )
            },
            overridden: true,
        };
    }

    for (backend, label) in [
        ("cuda", "CUDA"),
        ("rocm", "ROCm"),
        ("sycl", "SYCL"),
        ("vulkan", "Vulkan"),
    ] {
        if !rt_avail(backend) {
            continue;
        }
        let matching: Vec<&AiGpuDevice> = hw
            .gpus
            .iter()
            .filter(|g| g.discrete && g.supported_backends.iter().any(|b| b == backend))
            .collect();
        if matching.is_empty() {
            continue;
        }
        if let Some(best) = matching
            .iter()
            .find(|g| effective_vram(g.vram_total_mib * 90 / 100) >= req)
        {
            let mut detail = format!("{} ({} VRAM", best.name, format_gib(best.vram_total_mib));
            if let Some(cc) = &best.compute_capability {
                detail.push_str(&format!(", CC {cc}"));
            } else if let Some(gfx) = &best.gfx_target {
                detail.push_str(&format!(", {gfx}"));
            }
            detail.push(')');
            return AiBackendDecision {
                backend: backend.to_owned(),
                unit_label: format!("{} ({label})", best.name),
                multi_gpu_split: false,
                gpu_indices: vec![best.index],
                fits: true,
                fit_status: "vram".to_owned(),
                estimated_memory_mib: req,
                reason: format!(
                    "{detail} has enough dedicated VRAM for this {} model — fastest native backend.",
                    format_gib(req)
                ),
                overridden: false,
            };
        }
        if matching.len() > 1 {
            let combined: u64 = matching.iter().map(|g| g.vram_total_mib).sum();
            if effective_vram(combined * 88 / 100) >= req {
                return AiBackendDecision {
                    backend: backend.to_owned(),
                    unit_label: format!(
                        "{}× {} ({label} · Multi-GPU)",
                        matching.len(),
                        matching[0].name
                    ),
                    multi_gpu_split: true,
                    gpu_indices: matching.iter().map(|g| g.index).collect(),
                    fits: true,
                    fit_status: "multi_gpu_vram".to_owned(),
                    estimated_memory_mib: req,
                    reason: format!(
                        "Model needs {}, exceeding one GPU; splitting layers across {} GPUs ({} combined VRAM) with {label}.",
                        format_gib(req),
                        matching.len(),
                        format_gib(combined)
                    ),
                    overridden: false,
                };
            }
        }
    }

    let shared_budget = effective_ram(hw.cpu.ram_total_mib * 55 / 100);
    if req <= shared_budget {
        for (backend, label) in [("sycl", "SYCL"), ("vulkan", "Vulkan")] {
            if !rt_avail(backend) {
                continue;
            }
            if let Some(igpu) = hw
                .gpus
                .iter()
                .find(|g| !g.discrete && g.supported_backends.iter().any(|b| b == backend))
            {
                return AiBackendDecision {
                    backend: backend.to_owned(),
                    unit_label: format!("{} ({label})", igpu.name),
                    multi_gpu_split: false,
                    gpu_indices: vec![igpu.index],
                    fits: true,
                    fit_status: "shared_memory".to_owned(),
                    estimated_memory_mib: req,
                    reason: format!(
                        "Using integrated {} with {label} in shared system memory ({} RAM).",
                        igpu.name,
                        format_gib(hw.cpu.ram_total_mib)
                    ),
                    overridden: false,
                };
            }
        }
    }

    cpu_decision(hw, req, false, ram_cap)
}

/// The default and largest RAM cap, as the inference service enforces them.
pub fn ram_cap_range(ram_total_mib: u64) -> (u64, u64) {
    let max = (ram_total_mib * 60 / 100)
        .min(ram_total_mib.saturating_sub(3072))
        .max(2400);
    ((ram_total_mib / 2).clamp(2048, max), max)
}

fn cpu_decision(
    hw: &AiHardware,
    req: u64,
    overridden: bool,
    ram_cap: Option<u64>,
) -> AiBackendDecision {
    let raw_budget = ram_cap_range(hw.cpu.ram_total_mib).1;
    let ram_budget = match ram_cap {
        Some(cap) if hw.cpu.ram_total_mib > 0 => raw_budget.min(cap),
        Some(cap) => cap,
        None => raw_budget,
    };
    let fits = (hw.cpu.ram_total_mib == 0 && ram_cap.is_none()) || req <= ram_budget;
    let isa = isa_label(&hw.cpu.isa_tier);
    let reason = if overridden && fits {
        format!(
            "Manual override: running on CPU ({} cores, {isa}).",
            hw.cpu.physical_cores
        )
    } else if !fits {
        if let Some(cap) = ram_cap.filter(|&c| c <= raw_budget || hw.cpu.ram_total_mib == 0) {
            format!(
                "Model needs {}, exceeding the configured {} RAM cap.",
                format_gib(req),
                format_gib(cap)
            )
        } else {
            format!(
                "Model needs {}, exceeding safe RAM headroom ({} total RAM).",
                format_gib(req),
                format_gib(hw.cpu.ram_total_mib)
            )
        }
    } else if hw.gpus.iter().any(|g| g.discrete) {
        format!(
            "No compatible GPU runtime within the active VRAM budget is available; running on CPU ({} cores, {isa}).",
            hw.cpu.physical_cores
        )
    } else {
        format!(
            "No discrete GPU detected; running on CPU ({} cores, {isa} acceleration).",
            hw.cpu.physical_cores
        )
    };
    AiBackendDecision {
        backend: "cpu".to_owned(),
        unit_label: format!("CPU ({isa} · {} cores)", hw.cpu.physical_cores),
        multi_gpu_split: false,
        gpu_indices: Vec::new(),
        fits,
        fit_status: if fits { "ram" } else { "insufficient" }.to_owned(),
        estimated_memory_mib: req,
        reason,
        overridden,
    }
}

/// Basic GGUF metadata probed from a custom `.gguf` file header.
#[derive(Debug, Clone)]
pub struct GgufMeta {
    pub name: Option<String>,
    pub architecture: String,
    pub context_length: u64,
    pub supports_reasoning: bool,
    pub supports_embeddings: bool,
    pub size_bytes: u64,
    pub estimated_memory_mib: u64,
}

const MAX_GGUF_DEPTH: usize = 8;
const MAX_GGUF_ELEMENTS: u64 = 1 << 20;
const MAX_GGUF_BYTES: u64 = 16 << 20;

struct GgufBudget {
    elements: u64,
    bytes: u64,
}

impl GgufBudget {
    fn new() -> Self {
        Self {
            elements: MAX_GGUF_ELEMENTS,
            bytes: MAX_GGUF_BYTES,
        }
    }

    fn take_elements(&mut self, n: u64) -> Result<(), String> {
        self.elements = self
            .elements
            .checked_sub(n)
            .ok_or_else(|| "GGUF header exceeds element budget".to_owned())?;
        Ok(())
    }

    fn take_bytes(&mut self, n: u64) -> Result<(), String> {
        self.bytes = self
            .bytes
            .checked_sub(n)
            .ok_or_else(|| "GGUF header exceeds byte budget".to_owned())?;
        Ok(())
    }
}

/// Validates GGUF magic/version and extracts key header fields using the same
/// depth, element, and byte budgets as the inference service.
pub fn probe_gguf(path: &Path) -> Result<GgufMeta, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot read model file: {e}"))?;
    if !meta.is_file() || meta.len() < 24 {
        return Err("file is too small to be a valid GGUF model".into());
    }
    let file = fs::File::open(path).map_err(|e| format!("cannot open model file: {e}"))?;
    let mut r = BufReader::new(file);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)
        .map_err(|_| "failed to read GGUF header".to_owned())?;
    if &magic != b"GGUF" {
        return Err("not a GGUF file (missing GGUF magic header)".into());
    }
    let version = read_u32(&mut r)?;
    if !(2..=3).contains(&version) {
        return Err(format!("unsupported GGUF version {version}"));
    }
    let _tensors = read_u64(&mut r)?;
    let kv_count = read_u64(&mut r)?;
    if kv_count > 100_000 {
        return Err("corrupted GGUF header".into());
    }
    let mut name = None;
    let mut architecture = None;
    let mut context_length = None;
    let mut chat_template = None;
    let mut has_pooling = false;
    let mut has_embedding_len = false;
    let mut budget = GgufBudget::new();

    for _ in 0..kv_count {
        let key = read_gguf_string(&mut r, &mut budget)?;
        let vtype = read_u32(&mut r)?;
        let want_str = matches!(
            key.as_str(),
            "general.name" | "general.architecture" | "tokenizer.chat_template"
        );
        let want_u64 = key.ends_with(".context_length")
            || key.ends_with(".pooling_type")
            || key.ends_with(".embedding_length");
        if want_str && vtype == 8 {
            budget.take_elements(1)?;
            let val = read_gguf_string(&mut r, &mut budget)?;
            match key.as_str() {
                "general.name" => name = Some(val),
                "general.architecture" => architecture = Some(val),
                "tokenizer.chat_template" => chat_template = Some(val),
                _ => {}
            }
        } else if want_u64 && matches!(vtype, 4 | 5 | 10 | 11) {
            budget.take_elements(1)?;
            let size = if matches!(vtype, 4 | 5) { 4 } else { 8 };
            budget.take_bytes(size)?;
            let val = match vtype {
                4 => u64::from(read_u32(&mut r)?),
                5 => (read_u32(&mut r)? as i32).max(0) as u64,
                10 => read_u64(&mut r)?,
                11 => (read_u64(&mut r)? as i64).max(0) as u64,
                _ => unreachable!(),
            };
            if key.ends_with(".context_length") {
                context_length = Some(val);
            } else if key.ends_with(".pooling_type") && val > 0 {
                has_pooling = true;
            } else if key.ends_with(".embedding_length") && val > 0 {
                has_embedding_len = true;
            }
        } else {
            skip_gguf_value(&mut r, vtype, 0, &mut budget)?;
        }
    }

    let size_bytes = meta.len();
    let weights_mib = size_bytes / (1024 * 1024);
    let estimated_memory_mib = (weights_mib * 125 / 100).saturating_add(512);
    let supports_reasoning = chat_template.as_deref().is_some_and(|tpl| {
        tpl.contains("enable_thinking")
            || tpl.contains("<think>")
            || tpl.contains("<|think|>")
            || tpl.contains("<|channel>thought")
    });
    let arch_str = architecture.unwrap_or_else(|| "llama".to_owned());
    let supports_embeddings = has_pooling
        || has_embedding_len
        || matches!(
            arch_str.as_str(),
            "bert" | "nomic-bert" | "jina-bert-v2" | "bge" | "e5" | "snowflake-arctic-embed"
        );

    Ok(GgufMeta {
        name,
        architecture: arch_str,
        context_length: context_length.unwrap_or(8192).min(131_072),
        supports_reasoning,
        supports_embeddings,
        size_bytes,
        estimated_memory_mib,
    })
}

fn read_u32(r: &mut impl Read) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|_| "unexpected EOF".to_owned())?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)
        .map_err(|_| "unexpected EOF".to_owned())?;
    Ok(u64::from_le_bytes(b))
}

fn read_gguf_string(r: &mut impl Read, budget: &mut GgufBudget) -> Result<String, String> {
    let len = read_u64(r)?;
    if len > (1 << 20) {
        return Err("GGUF string too large".into());
    }
    budget.take_bytes(len)?;
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)
        .map_err(|_| "unexpected EOF".to_owned())?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip_gguf_value(
    r: &mut impl Read,
    vtype: u32,
    depth: usize,
    budget: &mut GgufBudget,
) -> Result<(), String> {
    if depth > MAX_GGUF_DEPTH {
        return Err("GGUF nesting depth exceeded".into());
    }
    budget.take_elements(1)?;
    let skip_bytes = |r: &mut dyn Read, n: u64, budget: &mut GgufBudget| -> Result<(), String> {
        budget.take_bytes(n)?;
        let mut remaining = n;
        let mut buf = [0u8; 4096];
        while remaining > 0 {
            let chunk = remaining.min(buf.len() as u64) as usize;
            r.read_exact(&mut buf[..chunk])
                .map_err(|_| "unexpected EOF".to_owned())?;
            remaining -= chunk as u64;
        }
        Ok(())
    };
    match vtype {
        0 | 1 | 7 => skip_bytes(r, 1, budget),
        2 | 3 => skip_bytes(r, 2, budget),
        4..=6 => skip_bytes(r, 4, budget),
        10..=12 => skip_bytes(r, 8, budget),
        8 => {
            let len = read_u64(r)?;
            if len > (1 << 20) {
                return Err("GGUF string too large".into());
            }
            skip_bytes(r, len, budget)
        }
        9 => {
            let elem = read_u32(r)?;
            let count = read_u64(r)?;
            if count > MAX_GGUF_ELEMENTS {
                return Err("GGUF array exceeds element budget".into());
            }
            for _ in 0..count {
                skip_gguf_value(r, elem, depth + 1, budget)?;
            }
            Ok(())
        }
        _ => Err("unknown GGUF value type".into()),
    }
}

fn parse_cpu_info(cpuinfo: &str, meminfo: &str) -> AiCpuInfo {
    let mut model = String::new();
    let mut logical_threads: u32 = 0;
    let mut physical_ids: BTreeSet<(String, String)> = BTreeSet::new();
    let mut cpu_cores: Option<u32> = None;
    let mut cur_phys = String::new();
    let mut cur_core = String::new();
    let mut flags_set: BTreeSet<&'static str> = BTreeSet::new();

    for line in cpuinfo.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !cur_phys.is_empty() || !cur_core.is_empty() {
                physical_ids.insert((cur_phys.clone(), cur_core.clone()));
                cur_phys.clear();
                cur_core.clear();
            }
            continue;
        }
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let (key, val) = (key.trim(), val.trim());
        match key {
            "processor" => logical_threads = logical_threads.saturating_add(1),
            "model name" if model.is_empty() => model = val.to_owned(),
            "physical id" => cur_phys = val.to_owned(),
            "core id" => cur_core = val.to_owned(),
            "cpu cores" if cpu_cores.is_none() => cpu_cores = val.parse().ok(),
            "flags" | "Features" if flags_set.is_empty() => {
                for tok in val.split_whitespace() {
                    for &w in &AI_CPU_FLAGS {
                        if tok == w {
                            flags_set.insert(w);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !cur_phys.is_empty() || !cur_core.is_empty() {
        physical_ids.insert((cur_phys, cur_core));
    }
    let logical_threads = logical_threads.max(1);
    let physical_cores = if !physical_ids.is_empty() {
        physical_ids.len() as u32
    } else {
        cpu_cores.unwrap_or(logical_threads)
    }
    .max(1);
    let isa_tier = if flags_set.contains("amx_tile")
        && (flags_set.contains("amx_int8") || flags_set.contains("amx_bf16"))
    {
        "amx"
    } else if flags_set.contains("avx512f") {
        "avx512"
    } else if flags_set.contains("avx2") && flags_set.contains("fma") {
        "avx2"
    } else {
        "baseline"
    };
    let mem_field = |prefix: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .map(|kib| kib / 1024)
            .unwrap_or(0)
    };
    AiCpuInfo {
        model: if model.is_empty() {
            "Unknown CPU".to_owned()
        } else {
            model
        },
        physical_cores,
        logical_threads,
        isa_tier: isa_tier.to_owned(),
        flags: flags_set.into_iter().map(str::to_owned).collect(),
        ram_total_mib: mem_field("MemTotal:"),
        ram_available_mib: mem_field("MemAvailable:"),
    }
}

fn normalize_pci_slot(id: &str) -> Option<String> {
    let (domain, rest) = id.trim().split_once(':')?;
    let domain = u32::from_str_radix(domain, 16).ok()?;
    Some(format!("{domain:04x}:{}", rest.to_ascii_lowercase()))
}

fn rocm_gfx_supported(gfx: &str) -> bool {
    matches!(
        gfx.trim().to_ascii_lowercase().as_str(),
        "gfx906"
            | "gfx908"
            | "gfx90a"
            | "gfx942"
            | "gfx1030"
            | "gfx1031"
            | "gfx1032"
            | "gfx1100"
            | "gfx1101"
            | "gfx1102"
            | "gfx1200"
            | "gfx1201"
    )
}

fn query_nvidia_smi() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/nvidia-smi")
        .args([
            "--query-gpu=index,pci.bus_id,name,compute_cap,memory.total,memory.used,driver_version",
            "--format=csv,noheader,nounits",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

struct KfdNodeInfo {
    pci_slot: Option<String>,
    gfx_target: String,
}

fn read_kfd_nodes(sysfs: &Path) -> Vec<KfdNodeInfo> {
    let Ok(entries) = fs::read_dir(sysfs.join("class/kfd/kfd/topology/nodes")) else {
        return Vec::new();
    };
    let mut nodes: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    nodes.sort();
    let mut out = Vec::new();
    for node in nodes {
        let Ok(props) = fs::read_to_string(node.join("properties")) else {
            continue;
        };
        let prop = |key: &str| {
            props
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        if let Some(raw) = prop("gfx_target_version ")
            && raw > 0
        {
            let major = raw / 10_000;
            let minor = (raw / 100) % 100;
            let stepping = raw % 100;
            let pci_slot = prop("location_id ").filter(|&loc| loc > 0).map(|loc| {
                let domain = prop("domain ").unwrap_or(0) as u32;
                let bus = (loc >> 8) & 0xff;
                let dev = (loc >> 3) & 0x1f;
                let func = loc & 0x7;
                format!("{domain:04x}:{bus:02x}:{dev:02x}.{func}")
            });
            out.push(KfdNodeInfo {
                pci_slot,
                gfx_target: format!("gfx{major}{minor:x}{stepping:x}"),
            });
        }
    }
    out
}
