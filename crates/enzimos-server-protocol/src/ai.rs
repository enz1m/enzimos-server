//! Local AI hardware, model catalogue, resource limits, device permissions,
//! LAN API access, and benchmark results.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

macro_rules! api_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

api_type! {
/// Detected CPU and system memory summary.
pub struct AiCpuInfo {
    pub model: String,
    pub physical_cores: u32,
    pub logical_threads: u32,
    /// `amx`, `avx512`, `avx2`, or `baseline`.
    pub isa_tier: String,
    pub flags: Vec<String>,
    #[ts(type = "number")]
    pub ram_total_mib: u64,
    #[ts(type = "number")]
    pub ram_available_mib: u64,
}
}

api_type! {
/// One detected GPU device.
pub struct AiGpuDevice {
    pub index: u32,
    /// `nvidia`, `amd`, `intel`, or `other`.
    pub vendor: String,
    pub name: String,
    pub pci_slot: String,
    pub driver: String,
    pub discrete: bool,
    #[ts(type = "number")]
    pub vram_total_mib: u64,
    #[ts(type = "number")]
    pub vram_used_mib: u64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_capability: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gfx_target: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    pub supported_backends: Vec<String>,
}
}

api_type! {
/// One detected Neural Processing Unit.
pub struct AiNpuDevice {
    pub vendor: String,
    pub name: String,
    pub driver: String,
    pub device_node: String,
    pub openvino_available: bool,
}
}

api_type! {
/// Availability of one inference runtime backend.
pub struct AiRuntimeStatus {
    pub id: String,
    pub installed: bool,
    pub available: bool,
    pub devices: Vec<String>,
}
}

api_type! {
/// Complete detected AI hardware inventory.
pub struct AiHardware {
    pub cpu: AiCpuInfo,
    pub gpus: Vec<AiGpuDevice>,
    pub npus: Vec<AiNpuDevice>,
    pub runtimes: Vec<AiRuntimeStatus>,
    pub multi_gpu: bool,
    #[ts(type = "number")]
    pub total_discrete_vram_mib: u64,
}
}

api_type! {
/// Automatic or overridden backend selection for a model or workload.
pub struct AiBackendDecision {
    pub backend: String,
    pub unit_label: String,
    pub multi_gpu_split: bool,
    pub gpu_indices: Vec<u32>,
    pub fits: bool,
    /// `vram`, `multi_gpu_vram`, `shared_memory`, `ram`, or `insufficient`.
    pub fit_status: String,
    #[ts(type = "number")]
    pub estimated_memory_mib: u64,
    pub reason: String,
    pub overridden: bool,
}
}

api_type! {
/// Active model download progress.
pub struct AiDownloadProgress {
    #[ts(type = "number")]
    pub downloaded_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// `downloading`, `verifying`, or `failed`.
    pub status: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
}

api_type! {
/// One catalogue or custom GGUF model.
pub struct AiModelEntry {
    pub id: String,
    pub title: String,
    pub description: String,
    /// `text`, `vision`, or `speech`.
    pub kind: String,
    /// `catalogue` or `custom`.
    pub source: String,
    pub installed: bool,
    /// Set up on this server, but its file is gone.
    pub missing: bool,
    pub is_default: bool,
    pub license: String,
    pub architecture: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub estimated_memory_mib: u64,
    #[ts(type = "number")]
    pub context_length: u64,
    pub supports_reasoning: bool,
    pub supports_vision: bool,
    pub decision: AiBackendDecision,
    /// `auto` or an explicit backend override (`cuda`, `rocm`, `sycl`, `vulkan`, `cpu`).
    pub backend_override: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_progress: Option<AiDownloadProgress>,
}
}

api_type! {
/// Which hardware unit runs each workload.
pub struct AiUnitAssignment {
    /// `chat`, `transcription`, or `embeddings`.
    pub workload: String,
    pub model: String,
    pub backend: String,
    pub unit_label: String,
    pub reason: String,
    pub overridden: bool,
}
}

api_type! {
/// Resource limits and master switch for Local AI.
pub struct AiLimits {
    pub enabled: bool,
    /// `auto`, `cuda`, `rocm`, `sycl`, `vulkan`, or `cpu`.
    pub backend_override: String,
    #[ts(type = "number")]
    pub ram_cap_mib: u64,
    #[ts(type = "number")]
    pub ram_safe_max_mib: u64,
    #[ts(type = "number")]
    pub vram_cap_mib: u64,
    #[ts(type = "number")]
    pub vram_safe_max_mib: u64,
    pub max_concurrent: u32,
    /// Answers the default model really runs at once; fewer when its context is small.
    pub parallel_answers: Option<u32>,
    #[ts(type = "number")]
    pub idle_unload_seconds: u64,
}
}

api_type! {
/// Per-device Local AI permission and request counts (counts only, never content).
pub struct AiDeviceUsage {
    pub id: String,
    pub name: String,
    pub account: String,
    pub allowed: bool,
    #[ts(type = "number")]
    pub requests_today: u64,
    #[ts(type = "number")]
    pub requests_7d: u64,
    #[ts(type = "number")]
    pub requests_total: u64,
}
}

api_type! {
/// Optional OpenAI-compatible LAN API key state (off by default).
pub struct AiLanAccess {
    pub enabled: bool,
    pub has_key: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_prefix: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    pub endpoint_url: String,
}
}

api_type! {
/// Returned once when a LAN API key is generated or rotated.
pub struct AiLanKeyCreated {
    pub api_key: String,
    pub lan: AiLanAccess,
}
}

api_type! {
/// One recorded benchmark run.
pub struct AiBenchmarkResult {
    pub model: String,
    pub backend: String,
    pub unit_label: String,
    #[ts(type = "number")]
    pub prompt_tokens: u64,
    #[ts(type = "number")]
    pub generated_tokens: u64,
    pub prompt_tps: f64,
    pub generation_tps: f64,
    pub ttft_ms: f64,
    #[ts(type = "number")]
    pub peak_memory_mib: u64,
    #[ts(type = "number")]
    pub measured_at: i64,
}
}

api_type! {
/// `GET /api/v1/ai/overview`: complete state for the Local AI page.
pub struct AiOverview {
    pub available: bool,
    pub enabled: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    pub hardware: AiHardware,
    pub default_decision: AiBackendDecision,
    pub models: Vec<AiModelEntry>,
    pub units: Vec<AiUnitAssignment>,
    pub limits: AiLimits,
    pub devices: Vec<AiDeviceUsage>,
    pub lan: AiLanAccess,
    pub benchmarks: Vec<AiBenchmarkResult>,
    /// Optional status note when a config change is deferred (409 busy) or
    /// saved while the inference service is stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_note: Option<String>,
}
}

api_type! {
/// `PUT /api/v1/ai/settings`: update Local AI configuration and limits.
pub struct AiSettingsUpdate {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_override: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_cap_mib: Option<u64>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_cap_mib: Option<u64>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u32>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_unload_seconds: Option<u64>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_backend: Option<AiModelBackendOverride>,
}
}

api_type! {
/// Per-model backend override pair.
pub struct AiModelBackendOverride {
    pub model_id: String,
    /// `auto`, `cuda`, `rocm`, `sycl`, `vulkan`, or `cpu`.
    pub backend: String,
}
}

api_type! {
/// `PUT /api/v1/ai/devices/{id}`: allow or revoke Local AI access for a paired device.
pub struct AiDeviceAccessUpdate {
    pub allowed: bool,
}
}

api_type! {
/// `PUT /api/v1/ai/lan-key`: toggle LAN OpenAI-compatible access.
pub struct AiLanToggle {
    pub enabled: bool,
}
}

api_type! {
/// `POST /api/v1/ai/benchmark`: request a benchmark run.
pub struct AiBenchmarkRequest {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
}
}

api_type! {
/// `POST /api/v1/ai/models/import`: import a custom GGUF file from a server path.
pub struct AiImportPathRequest {
    pub path: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}
}
