//! The server's Local AI management, model catalogue, hardware detection, per-device access/usage
//! counts, optional LAN OpenAI-compatible API key, and fair per-device request queuing.

mod pools;
pub use pools::resume;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use enzimos_server_protocol::{
    AiBenchmarkRequest, AiBenchmarkResult, AiDeviceAccessUpdate, AiDeviceUsage, AiDownloadProgress,
    AiHardware, AiImportPathRequest, AiLanAccess, AiLanKeyCreated, AiLanToggle, AiLimits,
    AiModelEntry, AiOverview, AiSettingsUpdate, AiStatus, AiUnitAssignment, DeviceFeature,
};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use tokio::sync::Semaphore;
use tokio_stream::StreamExt;

use crate::AppState;
use crate::ai_hardware;
use crate::auth::{Admin, Client, audit, lease::Lease};
use crate::dashboard::Update;
use crate::devices::DeviceAuth;
use crate::error::{Error, Result};
use crate::random;
use crate::store;

/// A transcription carries up to a minute of 16 kHz audio in base64.
const BODY_LIMIT: usize = 8 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MAX_IMPORT_JSON_BYTES: usize = 64 * 1024;
/// Answers at once when not overridden. They split the model's context, and a
/// desktop Assistant's first question needs more than half of it.
const DEFAULT_CONCURRENT: usize = 1;
const CONNECT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(10 * 60);

const HW_CACHE_TTL: Duration = Duration::from_secs(30);
const DEFERRED_RELOAD_INTERVAL: Duration = Duration::from_secs(2);

/// RAII guard that removes a staged `.part` file on drop unless disarmed after
/// a successful atomic rename (cleans up on client disconnect or cancellation).
struct TempFileGuard(Option<PathBuf>);

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn discard_download_parts(dir: &Path) -> std::io::Result<()> {
    use std::fs::{File, TryLockError, read_dir, remove_file};
    use std::os::unix::fs::MetadataExt;

    let lock = File::open(dir)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    for entry in read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((id, token)) = name
            .to_str()
            .and_then(|n| n.strip_prefix('.')?.strip_suffix(".part")?.rsplit_once('.'))
        else {
            continue;
        };
        if !CATALOGUE.iter().any(|spec| spec.id == id)
            || !data_encoding::BASE64URL_NOPAD
                .decode(token.as_bytes())
                .is_ok_and(|v| v.len() == 32)
        {
            continue;
        }
        let info = entry.metadata()?;
        if info.is_file() && info.uid() == nix::unistd::geteuid().as_raw() {
            remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[test]
fn old_download_parts_are_only_removed_when_no_download_holds_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let id = CATALOGUE[0].id;
    let stale = dir.join(format!(".{id}.{}.part", random::token()));
    let final_model = dir.join(format!("{id}.gguf"));
    let other = dir.join(format!(".import-{}.part", random::token()));
    std::fs::write(&stale, b"staged").unwrap();
    std::fs::hard_link(&stale, &final_model).unwrap();
    std::fs::write(&other, b"import").unwrap();
    let active = std::fs::File::open(dir).unwrap();
    active.lock_shared().unwrap();
    discard_download_parts(dir).unwrap();
    assert!(stale.exists());
    drop(active);
    discard_download_parts(dir).unwrap();
    assert!(!stale.exists() && other.exists());
    assert_eq!(std::fs::read(final_model).unwrap(), b"staged");
}

const DEFAULT_AI_CONFIG: &str = "/var/lib/enzimos-server-ai/config/enzimos/inference.json";
const DEFAULT_AI_MODELS_DIR: &str = "/var/lib/enzimos-server-ai/data/models";

const SETTING_CONFIG: &str = "local-ai-config";
const SETTING_LAN: &str = "local-ai-lan";
const SETTING_BENCHMARKS: &str = "local-ai-benchmarks";

struct CatalogSpec {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    kind: &'static str,
    license: &'static str,
    architecture: &'static str,
    size_bytes: u64,
    estimated_memory_mib: u64,
    context_length: u64,
    supports_reasoning: bool,
    supports_vision: bool,
    url: &'static str,
    sha256: &'static str,
}

/// The first one is recommended to a server without a model.
const CATALOGUE: &[CatalogSpec] = &[
    CatalogSpec {
        id: "lfm3-vl-2b",
        title: "LFM3-VL 2B (Q4_K_M)",
        description: "Recommended for the Assistant. Small and fast (~2 GiB RAM or 2+ GiB GPU).",
        kind: "text",
        license: "LFM Open License v1.0",
        architecture: "lfm3",
        size_bytes: 1_099_627_808,
        estimated_memory_mib: 2200,
        context_length: 8192,
        supports_reasoning: true,
        // Its picture part is a second file, which nothing on a server needs.
        supports_vision: false,
        url: "https://huggingface.co/LiquidAI/LFM3-VL-2B-GGUF/resolve/1add221a5ea6c047fcf1eaaf2d247939d7cf8849/LFM3-VL-2B-Q4_K_M.gguf",
        sha256: "56dac2e192ff0d9ab8507f4f1aeb4aed0463449bbbefaac79497f041c95f21eb",
    },
    CatalogSpec {
        id: "qwen3.5-2b",
        title: "Qwen3.5 2B (Q4_K_M)",
        description: "Compact tool-use model with thinking support (~2.5 GiB RAM or 2+ GiB GPU).",
        kind: "text",
        license: "Apache-2.0",
        architecture: "qwen35",
        size_bytes: 1_280_835_840,
        estimated_memory_mib: 2400,
        context_length: 32768,
        supports_reasoning: true,
        supports_vision: false,
        url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/f6d5376be1edb4d416d56da11e5397a961aca8ae/Qwen3.5-2B-Q4_K_M.gguf",
        sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
    },
    CatalogSpec {
        id: "qwen3.5-4b",
        title: "Qwen3.5 4B (Q4_K_M)",
        description: "Balanced reasoning and coding model (4+ GiB VRAM or 8+ GiB RAM).",
        kind: "text",
        license: "Apache-2.0",
        architecture: "qwen35",
        size_bytes: 2_740_937_888,
        estimated_memory_mib: 4096,
        context_length: 65536,
        supports_reasoning: true,
        supports_vision: false,
        url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q4_K_M.gguf",
        sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
    },
    CatalogSpec {
        id: "gemma-4-e4b",
        title: "Gemma 4 E4B (Q4_K_M)",
        description: "Multilingual reasoning model with CPU per-layer embeddings (4+ GiB GPU or 12+ GiB RAM).",
        kind: "text",
        license: "Apache-2.0",
        architecture: "gemma4",
        size_bytes: 4_977_171_584,
        estimated_memory_mib: 6144,
        context_length: 65536,
        supports_reasoning: true,
        supports_vision: false,
        url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf",
        sha256: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
    },
    CatalogSpec {
        id: "qwen3.5-9b",
        title: "Qwen3.5 9B (Q4_K_M)",
        description: "High-capability server model for discrete GPUs with 8+ GiB VRAM or 16+ GiB RAM.",
        kind: "text",
        license: "Apache-2.0",
        architecture: "qwen35",
        size_bytes: 5_680_522_464,
        estimated_memory_mib: 8192,
        context_length: 65536,
        supports_reasoning: true,
        supports_vision: false,
        url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-Q4_K_M.gguf",
        sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
    },
    CatalogSpec {
        id: "qwen3.5-9b-iq2-m",
        title: "Qwen3.5 9B (UD-IQ2_M)",
        description: "Compact 9B quantization for 6 GiB GPUs.",
        kind: "text",
        license: "Apache-2.0",
        architecture: "qwen35",
        size_bytes: 3_649_365_216,
        estimated_memory_mib: 6144,
        context_length: 65536,
        supports_reasoning: true,
        supports_vision: false,
        url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-UD-IQ2_M.gguf",
        sha256: "a31b6b4c603ddd66b5496ee065c9dd13b2b6de77dce9e5d59609aef8d39868e7",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCustomModel {
    id: String,
    title: String,
    architecture: String,
    size_bytes: u64,
    estimated_memory_mib: u64,
    context_length: u64,
    supports_reasoning: bool,
    #[serde(default)]
    supports_embeddings: bool,
    path: String,
    #[serde(default)]
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_auto")]
    backend_override: String,
    #[serde(default)]
    default_model: Option<String>,
    #[serde(default)]
    ram_cap_mib: Option<u64>,
    #[serde(default)]
    vram_cap_mib: Option<u64>,
    #[serde(default = "default_concurrent")]
    max_concurrent: u32,
    #[serde(default = "default_idle")]
    idle_unload_seconds: u64,
    #[serde(default)]
    model_backends: HashMap<String, String>,
    #[serde(default)]
    installed_catalogue: HashMap<String, String>,
    #[serde(default)]
    pools: HashMap<String, pools::Pool>,
    #[serde(default)]
    pending: HashMap<String, pools::Pool>,
    #[serde(default)]
    custom_models: HashMap<String, StoredCustomModel>,
}

fn default_true() -> bool {
    true
}
fn default_auto() -> String {
    "auto".to_owned()
}
fn default_concurrent() -> u32 {
    DEFAULT_CONCURRENT as u32
}
fn default_idle() -> u64 {
    300
}

impl Default for StoredConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend_override: "auto".to_owned(),
            default_model: None,
            ram_cap_mib: None,
            vram_cap_mib: None,
            max_concurrent: DEFAULT_CONCURRENT as u32,
            idle_unload_seconds: 300,
            model_backends: HashMap::new(),
            installed_catalogue: HashMap::new(),
            pools: HashMap::new(),
            pending: HashMap::new(),
            custom_models: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredLan {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    key_hash_hex: Option<String>,
    #[serde(default)]
    key_prefix: Option<String>,
    #[serde(default)]
    created_at: Option<i64>,
}

impl StoredConfig {
    fn backend_for(&self, model: Option<&str>) -> &str {
        model
            .and_then(|id| self.model_backends.get(id))
            .map(String::as_str)
            .filter(|b| *b != "auto")
            .unwrap_or(&self.backend_override)
    }

    /// Another model must not take the place of the one in use just because it arrives.
    fn keep_default(&mut self, arriving: &str) {
        if self.default_model.is_some() || self.installed_catalogue.contains_key(arriving) {
            return;
        }
        let mut offered = CATALOGUE.iter().map(|spec| spec.id);
        self.default_model = offered
            .find(|id| self.installed_catalogue.contains_key(*id))
            .map(str::to_owned)
            .or_else(|| self.custom_models.keys().min().cloned());
    }
}

#[test]
fn a_new_model_does_not_replace_the_one_in_use() {
    let mut cfg = StoredConfig::default();
    cfg.keep_default(CATALOGUE[0].id);
    assert_eq!(cfg.default_model, None);
    cfg.installed_catalogue
        .insert("qwen3.5-2b".into(), "/models/qwen3.5-2b.gguf".into());
    cfg.keep_default("qwen3.5-2b");
    assert_eq!(cfg.default_model, None);
    cfg.keep_default(CATALOGUE[0].id);
    assert_eq!(cfg.default_model.as_deref(), Some("qwen3.5-2b"));
}

type Backend = tokio::sync::OwnedRwLockReadGuard<Option<String>>;

// Applying a backend stops the service's worker. Keep the read lock through the last streamed byte.
async fn select_backend(ai: &Ai, wanted: &str) -> Result<Backend> {
    let current = ai.backend.clone().read_owned().await;
    if current.as_deref() == Some(wanted) {
        return Ok(current);
    }
    drop(current);
    let mut active = ai.backend.clone().write_owned().await;
    if active.as_deref() != Some(wanted) {
        let socket = ai.socket.as_deref().ok_or_else(unavailable)?;
        *active = None;
        let response = forward(
            socket,
            "POST",
            "/v1/config/apply",
            Some(HeaderValue::from_static("application/json")),
            Bytes::from(serde_json::json!({"backend":wanted}).to_string()),
        )
        .await?;
        if !response.status().is_success() {
            return Err(Error::new(
                response.status(),
                "ai-config-rejected",
                "Could not switch the model's processing unit",
            ));
        }
        *active = Some(wanted.to_owned());
    }
    Ok(active.downgrade())
}

struct ActiveDownload {
    progress: AiDownloadProgress,
    cancelled: Arc<AtomicBool>,
}

pub struct Ai {
    socket: Option<PathBuf>,
    #[allow(dead_code)]
    config_path: PathBuf,
    models_dir: PathBuf,
    /// Apps' token digests by app id, from the root service.
    app_tokens: Mutex<(i64, HashMap<String, String>)>,
    service: Mutex<(u32, Arc<Semaphore>)>,
    devices: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Requests per device on `day` (days since the epoch).
    counts: Mutex<HashMap<String, (i64, u64)>>,
    downloads: Mutex<HashMap<String, ActiveDownload>>,
    /// Cached hardware inventory (TTL 30s) so request-path checks do not spawn probes.
    hw_cache: Mutex<Option<(Instant, AiHardware)>>,
    sync_note: Mutex<Option<String>>,
    pool_models: AtomicBool,
    deferred_reload_active: AtomicBool,
    publication: tokio::sync::Mutex<()>,
    config_update: tokio::sync::Mutex<()>,
    backend: Arc<tokio::sync::RwLock<Option<String>>>,
}

impl Default for Ai {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Ai {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self::with_paths(socket, None, None)
    }

    pub fn with_paths(
        socket: Option<PathBuf>,
        config_path: Option<PathBuf>,
        models_dir: Option<PathBuf>,
    ) -> Self {
        let models_dir = models_dir.unwrap_or_else(|| PathBuf::from(DEFAULT_AI_MODELS_DIR));
        if let Err(e) = discard_download_parts(&models_dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "could not clear unfinished model downloads");
        }
        Self {
            socket,
            config_path: config_path.unwrap_or_else(|| PathBuf::from(DEFAULT_AI_CONFIG)),
            models_dir,
            app_tokens: Mutex::default(),
            service: Mutex::new((
                DEFAULT_CONCURRENT as u32,
                Arc::new(Semaphore::new(DEFAULT_CONCURRENT)),
            )),
            devices: Mutex::default(),
            counts: Mutex::default(),
            downloads: Mutex::default(),
            hw_cache: Mutex::default(),
            sync_note: Mutex::default(),
            pool_models: AtomicBool::new(false),
            deferred_reload_active: AtomicBool::new(false),
            publication: tokio::sync::Mutex::new(()),
            config_update: tokio::sync::Mutex::new(()),
            backend: Arc::default(),
        }
    }

    async fn detect_hardware_cached(&self, force_refresh: bool) -> Result<AiHardware> {
        if !force_refresh {
            let guard = self.hw_cache.lock().expect("ai lock");
            if let Some((at, hw)) = guard.as_ref()
                && at.elapsed() < HW_CACHE_TTL
            {
                return Ok(hw.clone());
            }
        }
        let hw = tokio::task::spawn_blocking(ai_hardware::detect_hardware)
            .await
            .map_err(Error::internal)?;
        *self.hw_cache.lock().expect("ai lock") = Some((Instant::now(), hw.clone()));
        Ok(hw)
    }

    fn set_sync_note(&self, note: Option<String>) {
        *self.sync_note.lock().expect("ai lock") = note;
    }

    fn sync_note(&self) -> Option<String> {
        self.sync_note.lock().expect("ai lock").clone()
    }

    fn service_semaphore(&self, max_concurrent: u32) -> Arc<Semaphore> {
        let limit = max_concurrent.clamp(1, 8);
        let mut guard = self.service.lock().expect("ai lock");
        if guard.0 != limit {
            *guard = (limit, Arc::new(Semaphore::new(limit as usize)));
        }
        guard.1.clone()
    }

    fn device_turn(&self, device: &str) -> Arc<Semaphore> {
        self.devices
            .lock()
            .expect("ai lock")
            .entry(device.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone()
    }

    fn count(&self, device: &str, now: i64) {
        let day = now.div_euclid(86_400);
        let mut counts = self.counts.lock().expect("ai lock");
        let entry = counts.entry(device.to_owned()).or_insert((day, 0));
        if entry.0 != day {
            *entry = (day, 0);
        }
        entry.1 += 1;
    }

    pub fn requests_today(&self, device: &str, now: i64) -> u64 {
        let day = now.div_euclid(86_400);
        match self.counts.lock().expect("ai lock").get(device) {
            Some((d, n)) if *d == day => *n,
            _ => 0,
        }
    }

    fn models_storage_dir(&self) -> Result<PathBuf> {
        if fs_writable(&self.models_dir) {
            return Ok(self.models_dir.clone());
        }
        Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ai-store-unwritable",
            format!(
                "Local AI model store ({}) is not writable",
                self.models_dir.display()
            ),
        ))
    }
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn file_sha256_hex(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn set_shared_model_mode(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o640))?;
    }
    Ok(())
}

/// The RAM cap in force: the owner's, or the default the page shows.
fn ram_cap(cfg: &StoredConfig, hw: &AiHardware) -> Option<u64> {
    if hw.cpu.ram_total_mib == 0 {
        return cfg.ram_cap_mib;
    }
    let (default, max) = ai_hardware::ram_cap_range(hw.cpu.ram_total_mib);
    Some(cfg.ram_cap_mib.unwrap_or(default).clamp(1024, max))
}

/// Whether a model may use as much memory as it needs. `ai-memory-cap` means that a higher
/// limit would be enough.
fn fits(cfg: &StoredConfig, hw: &AiHardware, model: &str) -> Result<()> {
    let needs = CATALOGUE
        .iter()
        .find(|spec| spec.id == model)
        .map(|spec| spec.estimated_memory_mib)
        .or_else(|| cfg.custom_models.get(model).map(|c| c.estimated_memory_mib));
    let Some(needs) = needs else {
        return Ok(());
    };
    let backend = Some(cfg.backend_for(Some(model)));
    let within = |ram, vram| ai_hardware::recommend_backend(hw, needs, backend, ram, vram);
    let decision = within(ram_cap(cfg, hw), cfg.vram_cap_mib);
    if decision.fits {
        return Ok(());
    }
    let code = if within(None, None).fits {
        "ai-memory-cap"
    } else {
        "ai-out-of-memory"
    };
    Err(Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        decision.reason,
    ))
}

/// Builds the narrow typed `POST /v1/config/apply` RPC payload. Never sends
/// `runtimes` or `speech` — the inference service derives installed runtimes
/// itself and confines new model paths to its model store.
fn build_apply_rpc_payload(
    cfg: &StoredConfig,
    hw: &AiHardware,
    allow_pools: bool,
) -> serde_json::Value {
    let mut models = serde_json::Map::new();

    for (id, path) in &cfg.installed_catalogue {
        if let Some(spec) = CATALOGUE.iter().find(|s| s.id == id)
            && !cfg.pools.get(id).is_some_and(pools::Pool::closed)
            && (allow_pools || !Path::new(path).starts_with("/srv/pools"))
            && Path::new(path).is_file()
        {
            models.insert(
                id.clone(),
                serde_json::json!({
                    "path": path,
                    "sha256": spec.sha256,
                    "kind": "llm",
                    "title": spec.title,
                    "architecture": spec.architecture,
                    "supports_reasoning": spec.supports_reasoning,
                    "embeddings": spec.kind == "text",
                    "context": spec.context_length,
                }),
            );
        }
    }

    for custom in cfg.custom_models.values() {
        if !cfg.pools.get(&custom.id).is_some_and(pools::Pool::closed)
            && (!Path::new(&custom.path).starts_with("/srv/pools")
                || allow_pools && is_hex64(&custom.sha256))
            && Path::new(&custom.path).is_file()
        {
            let sha = if is_hex64(&custom.sha256) {
                custom.sha256.clone()
            } else {
                file_sha256_hex(Path::new(&custom.path)).unwrap_or_default()
            };
            if is_hex64(&sha) {
                models.insert(
                    custom.id.clone(),
                    serde_json::json!({
                        "path": custom.path,
                        "sha256": sha,
                        "kind": "llm",
                        "title": custom.title,
                        "architecture": custom.architecture,
                        "supports_reasoning": custom.supports_reasoning,
                        "embeddings": custom.supports_embeddings,
                        "context": custom.context_length,
                    }),
                );
            }
        }
    }

    let default_model = cfg
        .default_model
        .clone()
        .filter(|id| models.contains_key(id))
        .or_else(|| models.keys().next().cloned());

    let default_mem = default_model
        .as_deref()
        .and_then(|id| {
            CATALOGUE
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.estimated_memory_mib)
                .or_else(|| cfg.custom_models.get(id).map(|c| c.estimated_memory_mib))
        })
        .unwrap_or(2400);
    let effective_backend = cfg.backend_for(default_model.as_deref());
    let decision = ai_hardware::recommend_backend(
        hw,
        default_mem,
        Some(effective_backend),
        ram_cap(cfg, hw),
        cfg.vram_cap_mib,
    );

    let mut mem_policy = serde_json::Map::new();
    if let Some(ram_cap) = ram_cap(cfg, hw) {
        mem_policy.insert("cap_mib".into(), serde_json::json!(ram_cap));
    }
    if let Some(vram_cap) = cfg.vram_cap_mib {
        mem_policy.insert("gpu_cap_mib".into(), serde_json::json!(vram_cap));
    }
    mem_policy.insert(
        "idle_unload_seconds".into(),
        serde_json::json!(cfg.idle_unload_seconds),
    );

    let mut payload = serde_json::Map::new();
    payload.insert("backend".into(), serde_json::json!(effective_backend));
    if let Some(dm) = default_model {
        payload.insert("default_model".into(), serde_json::json!(dm));
    }
    payload.insert(
        "memory_mib".into(),
        serde_json::json!(ram_cap(cfg, hw).unwrap_or(3072)),
    );
    payload.insert(
        "idle_seconds".into(),
        serde_json::json!(match cfg.idle_unload_seconds {
            0 => 3600,
            seconds => seconds.min(3600),
        }),
    );
    payload.insert(
        "max_concurrent".into(),
        serde_json::json!(cfg.max_concurrent.clamp(1, 8)),
    );
    payload.insert(
        "multi_gpu_split".into(),
        serde_json::json!(decision.multi_gpu_split),
    );
    payload.insert("models".into(), serde_json::Value::Object(models));
    payload.insert(
        "memory_policy".into(),
        serde_json::Value::Object(mem_policy),
    );
    serde_json::Value::Object(payload)
}

fn spawn_deferred_reload(state: AppState) {
    if state
        .ai
        .deferred_reload_active
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    tokio::spawn(async move {
        for _ in 0..150 {
            tokio::time::sleep(DEFERRED_RELOAD_INTERVAL).await;
            let _guard = state.ai.config_update.lock().await;
            let Ok(cfg) = load_config(&state).await else {
                break;
            };
            let Ok(hw) = state.ai.detect_hardware_cached(false).await else {
                continue;
            };
            let allow = pools::supported(&state, &cfg).await;
            let Ok(rpc_body) =
                tokio::task::spawn_blocking(move || build_apply_rpc_payload(&cfg, &hw, allow))
                    .await
            else {
                continue;
            };
            let Some(socket) = state.ai.socket.clone() else {
                break;
            };
            let Ok(bytes) = serde_json::to_vec(&rpc_body) else {
                break;
            };
            let Ok(mut active) = state.ai.backend.try_write() else {
                continue;
            };
            *active = None;
            match forward(
                &socket,
                "POST",
                "/v1/config/apply",
                Some(HeaderValue::from_static("application/json")),
                Bytes::from(bytes),
            )
            .await
            {
                Ok(resp) if resp.status().is_success() => {
                    *active = rpc_body["backend"].as_str().map(str::to_owned);
                    state.ai.set_sync_note(None);
                    drop(active);
                    drop(_guard);
                    pools::recover(&state).await;
                    break;
                }
                Ok(resp) if resp.status() == StatusCode::CONFLICT => continue,
                _ => break,
            }
        }
        state
            .ai
            .deferred_reload_active
            .store(false, Ordering::SeqCst);
    });
}

/// Propagates Local AI settings and registered models to `enzimos-inference`
/// exclusively through the typed `POST /v1/config/apply` RPC over the
/// inference socket. Only falls back to `/v1/config/reload` on HTTP 404;
/// HTTP 400 and other rejections are surfaced directly to the UI.
async fn sync_inference_config(
    state: &AppState,
    cfg: &StoredConfig,
    hw: &AiHardware,
) -> Result<()> {
    let socket = state.ai.socket.as_deref().ok_or_else(unavailable)?;

    let allow = pools::supported(state, cfg).await;
    let cfg_clone = cfg.clone();
    let hw_clone = hw.clone();
    let rpc_body =
        tokio::task::spawn_blocking(move || build_apply_rpc_payload(&cfg_clone, &hw_clone, allow))
            .await
            .map_err(Error::internal)?;
    let payload = Bytes::from(serde_json::to_vec(&rpc_body).map_err(Error::internal)?);

    let Ok(mut active) = state.ai.backend.try_write() else {
        state
            .ai
            .set_sync_note(Some("Applies when the current request finishes".to_owned()));
        spawn_deferred_reload(state.clone());
        return Ok(());
    };
    *active = None;
    match forward(
        socket,
        "POST",
        "/v1/config/apply",
        Some(HeaderValue::from_static("application/json")),
        payload,
    )
    .await
    {
        Ok(resp) if resp.status().is_success() => {
            *active = rpc_body["backend"].as_str().map(str::to_owned);
            state.ai.set_sync_note(None);
            Ok(())
        }
        Ok(resp) if resp.status() == StatusCode::CONFLICT => {
            state
                .ai
                .set_sync_note(Some("Applies when the current request finishes".to_owned()));
            spawn_deferred_reload(state.clone());
            Ok(())
        }
        Ok(resp) if resp.status() == StatusCode::NOT_FOUND => {
            let r = forward(
                socket,
                "POST",
                "/v1/config/reload",
                Some(HeaderValue::from_static("application/json")),
                Bytes::from_static(b"{}"),
            )
            .await?;
            if !r.status().is_success() {
                return Err(Error::new(
                    r.status(),
                    "ai-config-rejected",
                    "inference reload failed",
                ));
            }
            state.ai.set_sync_note(Some(
                "Upgrade the inference service to apply new settings".to_owned(),
            ));
            Ok(())
        }
        Ok(resp) => {
            let status = if resp.status().is_client_error() {
                resp.status()
            } else {
                StatusCode::BAD_GATEWAY
            };
            let body = resp
                .into_body()
                .collect()
                .await
                .ok()
                .map(|b| b.to_bytes())
                .unwrap_or_default();
            let detail = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    format!(
                        "inference service rejected config (HTTP {})",
                        status.as_u16()
                    )
                });
            Err(Error::new(status, "ai-config-rejected", detail))
        }
        Err(e) => Err(e),
    }
}

fn fs_writable(path: &Path) -> bool {
    if path.is_dir() {
        let probe = path.join(".write-probe");
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return true;
        }
        return false;
    }
    std::fs::create_dir_all(path).is_ok()
}

fn unavailable() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "ai-unavailable",
        "the server's AI is not running",
    )
}

fn disabled_err() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "ai-disabled",
        "Local AI is turned off by the server administrator",
    )
}

async fn load_config(state: &AppState) -> Result<StoredConfig> {
    let raw = state
        .store
        .run(|conn| store::setting(conn, SETTING_CONFIG))
        .await?;
    let mut cfg: StoredConfig = raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    pools::placements(state, &mut cfg).await;
    Ok(cfg)
}

async fn save_config(state: &AppState, cfg: &StoredConfig) -> Result<()> {
    let json = serde_json::to_string(cfg).map_err(Error::internal)?;
    state
        .store
        .run(move |conn| store::set_setting(conn, SETTING_CONFIG, Some(&json)))
        .await
}

async fn load_lan(state: &AppState) -> Result<StoredLan> {
    let raw = state
        .store
        .run(|conn| store::setting(conn, SETTING_LAN))
        .await?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

async fn save_lan(state: &AppState, lan: &StoredLan) -> Result<()> {
    let json = serde_json::to_string(lan).map_err(Error::internal)?;
    state
        .store
        .run(move |conn| store::set_setting(conn, SETTING_LAN, Some(&json)))
        .await
}

async fn load_benchmarks(state: &AppState) -> Result<Vec<AiBenchmarkResult>> {
    let raw = state
        .store
        .run(|conn| store::setting(conn, SETTING_BENCHMARKS))
        .await?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

async fn save_benchmarks(state: &AppState, rows: &[AiBenchmarkResult]) -> Result<()> {
    let json = serde_json::to_string(rows).map_err(Error::internal)?;
    state
        .store
        .run(move |conn| store::set_setting(conn, SETTING_BENCHMARKS, Some(&json)))
        .await
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn valid_backend_choice(value: &str) -> bool {
    matches!(value, "auto" | "cuda" | "rocm" | "sycl" | "vulkan" | "cpu")
}

async fn forward(
    socket: &Path,
    method: &str,
    path: &str,
    content_type: Option<HeaderValue>,
    body: Bytes,
) -> Result<hyper::Response<hyper::body::Incoming>> {
    let stream = tokio::time::timeout(CONNECT, tokio::net::UnixStream::connect(socket))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| unavailable())?;
    tokio::spawn(connection);
    let mut request = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    let request = request
        .body(http_body_util::Full::new(body))
        .map_err(Error::internal)?;
    sender
        .send_request(request)
        .await
        .map_err(|_| unavailable())
}

pub async fn models(state: &AppState) -> Vec<String> {
    let Ok(cfg) = load_config(state).await else {
        return Vec::new();
    };
    pools::ready(state, &cfg)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|model| model.id)
        .collect()
}

struct LiveModel {
    id: String,
    parallel: Option<u32>,
}

/// The service's models, or `None` when it does not answer. systemd holds the
/// socket open while the service is stopped or broken, so only an answer
/// counts. The connection that starts the service can close before it listens.
async fn answered_models(state: &AppState) -> Option<Vec<LiveModel>> {
    let socket = state.ai.socket.as_deref()?;
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if !socket.exists() {
            return None;
        }
        let Ok(response) = forward(socket, "GET", "/v1/models", None, Bytes::new()).await else {
            continue;
        };
        if !response.status().is_success() {
            return None;
        }
        let body = response.into_body().collect().await.ok()?.to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&body).ok()?;
        state
            .ai
            .pool_models
            .store(value["pool_models"] == true, Ordering::Release);
        return Some(
            value["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    Some(LiveModel {
                        id: m["id"].as_str()?.to_owned(),
                        parallel: m["parallel"].as_u64().and_then(|n| n.try_into().ok()),
                    })
                })
                .collect(),
        );
    }
    None
}

pub fn routes() -> Router<AppState> {
    let import_route = Router::new()
        .route("/ai/models/import", post(import_model))
        .layer(DefaultBodyLimit::disable());

    Router::new()
        .route("/ai", get(status))
        .route("/ai/overview", get(overview))
        .route("/ai/settings", put(update_settings))
        .route(
            "/ai/models/{id}/download",
            post(start_download).delete(cancel_download),
        )
        .route("/ai/models/{id}/move", post(pools::move_model))
        .route("/ai/models/{id}", delete(remove_model))
        .route("/ai/devices/{id}", put(set_device_access))
        .route(
            "/ai/lan-key",
            post(generate_lan_key)
                .put(toggle_lan_access)
                .delete(revoke_lan_key),
        )
        .route("/ai/benchmark", post(run_benchmark))
        .route("/device/ai/v1/models", get(list_models))
        .route("/device/ai/v1/chat/completions", post(chat))
        .route("/device/ai/v1/embeddings", post(embeddings))
        .route("/device/ai/v1/audio/transcriptions", post(transcribe))
        .route("/ai/v1/models", get(lan_models))
        .route("/ai/v1/chat/completions", post(lan_chat))
        .route("/ai/v1/embeddings", post(lan_embeddings))
        .route("/ai/v1/audio/transcriptions", post(lan_transcribe))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .merge(import_route)
}

async fn status(State(state): State<AppState>, _admin: Admin) -> Json<AiStatus> {
    let cfg = load_config(&state).await.unwrap_or_default();
    let live = if cfg.enabled {
        pools::ready(&state, &cfg).await
    } else {
        None
    };
    Json(AiStatus {
        available: live.is_some(),
        models: live
            .unwrap_or_default()
            .into_iter()
            .map(|model| model.id)
            .collect(),
    })
}

async fn build_overview(state: &AppState) -> Result<AiOverview> {
    // Completion saves the new path before clearing the job. Read in reverse
    // order so a refresh cannot miss both and stop tracking the move early.
    let downloads_snapshot: HashMap<String, AiDownloadProgress> = state
        .ai
        .downloads
        .lock()
        .expect("ai lock")
        .iter()
        .map(|(k, v)| (k.clone(), v.progress.clone()))
        .collect();

    let cfg = load_config(state).await?;
    let lan = load_lan(state).await?;
    let benchmarks = load_benchmarks(state).await?;
    let hw: AiHardware = state.ai.detect_hardware_cached(true).await?;

    let live = pools::ready(state, &cfg).await;
    let available = cfg.enabled && live.is_some();
    let live_models = live.unwrap_or_default();
    let target = pools::target(state).await.unwrap_or_default();
    let offline = |id: &str| cfg.pools.contains_key(id) && !live_models.iter().any(|m| m.id == id);

    let default_override = cfg.backend_override.as_str();
    let mut model_entries = Vec::new();

    for spec in CATALOGUE {
        let path = cfg.installed_catalogue.get(spec.id);
        let missing = offline(spec.id) || path.is_some_and(|path| !Path::new(path).is_file());
        let installed = !missing && (path.is_some() || live_models.iter().any(|m| m.id == spec.id));
        let override_str = cfg
            .model_backends
            .get(spec.id)
            .map(String::as_str)
            .unwrap_or("auto");
        let effective_override = if override_str == "auto" {
            default_override
        } else {
            override_str
        };
        let decision = ai_hardware::recommend_backend(
            &hw,
            spec.estimated_memory_mib,
            Some(effective_override),
            ram_cap(&cfg, &hw),
            cfg.vram_cap_mib,
        );
        model_entries.push(AiModelEntry {
            id: spec.id.to_owned(),
            title: spec.title.to_owned(),
            description: spec.description.to_owned(),
            kind: spec.kind.to_owned(),
            source: "catalogue".to_owned(),
            installed,
            missing,
            is_default: false,
            license: spec.license.to_owned(),
            architecture: spec.architecture.to_owned(),
            size_bytes: spec.size_bytes,
            estimated_memory_mib: spec.estimated_memory_mib,
            context_length: spec.context_length,
            supports_reasoning: spec.supports_reasoning,
            supports_vision: spec.supports_vision,
            decision,
            backend_override: override_str.to_owned(),
            pool: cfg.pools.get(spec.id).map(|p| p.label.clone()),
            download_progress: downloads_snapshot.get(spec.id).cloned(),
        });
    }

    for custom in cfg.custom_models.values() {
        let override_str = cfg
            .model_backends
            .get(&custom.id)
            .map(String::as_str)
            .unwrap_or("auto");
        let effective_override = if override_str == "auto" {
            default_override
        } else {
            override_str
        };
        let decision = ai_hardware::recommend_backend(
            &hw,
            custom.estimated_memory_mib,
            Some(effective_override),
            ram_cap(&cfg, &hw),
            cfg.vram_cap_mib,
        );
        let missing = offline(&custom.id) || !Path::new(&custom.path).is_file();
        model_entries.push(AiModelEntry {
            id: custom.id.clone(),
            title: custom.title.clone(),
            description: format!("Custom GGUF ({})", custom.architecture),
            kind: "text".to_owned(),
            source: "custom".to_owned(),
            installed: !missing,
            missing,
            is_default: false,
            license: "Custom".to_owned(),
            architecture: custom.architecture.clone(),
            size_bytes: custom.size_bytes,
            estimated_memory_mib: custom.estimated_memory_mib,
            context_length: custom.context_length,
            supports_reasoning: custom.supports_reasoning,
            supports_vision: false,
            decision,
            backend_override: override_str.to_owned(),
            pool: cfg.pools.get(&custom.id).map(|p| p.label.clone()),
            download_progress: downloads_snapshot.get(&custom.id).cloned(),
        });
    }

    let default_model = cfg
        .default_model
        .clone()
        .filter(|id| model_entries.iter().any(|m| m.id == *id && m.installed))
        .or_else(|| {
            model_entries
                .iter()
                .find(|m| m.installed)
                .map(|m| m.id.clone())
        });

    for m in &mut model_entries {
        m.is_default = default_model.as_deref() == Some(m.id.as_str());
    }

    let default_mem = model_entries
        .iter()
        .find(|m| m.is_default)
        .map_or(2400, |m| m.estimated_memory_mib);
    let default_decision = ai_hardware::recommend_backend(
        &hw,
        default_mem,
        Some(cfg.backend_for(default_model.as_deref())),
        ram_cap(&cfg, &hw),
        cfg.vram_cap_mib,
    );

    let npu_speech = hw.npus.iter().find(|n| n.openvino_available);
    let speech_unit = if let Some(npu) = npu_speech {
        AiUnitAssignment {
            workload: "transcription".to_owned(),
            model: "whisper".to_owned(),
            backend: "openvino".to_owned(),
            unit_label: format!("{} (OpenVINO)", npu.name),
            reason: format!(
                "Offloading speech transcription to {} via OpenVINO.",
                npu.name
            ),
            overridden: false,
        }
    } else if default_decision.backend != "cpu" {
        AiUnitAssignment {
            workload: "transcription".to_owned(),
            model: "whisper".to_owned(),
            backend: default_decision.backend.clone(),
            unit_label: default_decision.unit_label.clone(),
            reason: format!(
                "Using {} for fast speech transcription.",
                default_decision.unit_label
            ),
            overridden: default_decision.overridden,
        }
    } else {
        AiUnitAssignment {
            workload: "transcription".to_owned(),
            model: "whisper".to_owned(),
            backend: "cpu".to_owned(),
            unit_label: format!(
                "CPU ({} · {} cores)",
                ai_hardware::isa_label(&hw.cpu.isa_tier),
                hw.cpu.physical_cores
            ),
            reason: "Running Whisper speech transcription on CPU.".to_owned(),
            overridden: false,
        }
    };

    let units = vec![
        AiUnitAssignment {
            workload: "chat".to_owned(),
            model: default_model
                .clone()
                .unwrap_or_else(|| CATALOGUE[0].id.into()),
            backend: default_decision.backend.clone(),
            unit_label: default_decision.unit_label.clone(),
            reason: default_decision.reason.clone(),
            overridden: default_decision.overridden,
        },
        speech_unit,
        AiUnitAssignment {
            workload: "embeddings".to_owned(),
            model: default_model
                .clone()
                .unwrap_or_else(|| CATALOGUE[0].id.into()),
            backend: default_decision.backend.clone(),
            unit_label: default_decision.unit_label.clone(),
            reason: format!(
                "OpenAI-compatible /v1/embeddings runs on {}.",
                default_decision.unit_label
            ),
            overridden: default_decision.overridden,
        },
    ];

    let (ram_default, ram_safe_max) = ai_hardware::ram_cap_range(hw.cpu.ram_total_mib);
    let ram_cap_mib = ram_cap(&cfg, &hw).unwrap_or(ram_default);
    let vram_total = hw.total_discrete_vram_mib;
    let vram_safe_max = vram_total * 90 / 100;
    let vram_default = vram_total * 80 / 100;

    let limits = AiLimits {
        enabled: cfg.enabled,
        backend_override: cfg.backend_override,
        ram_cap_mib,
        ram_safe_max_mib: ram_safe_max,
        vram_cap_mib: if vram_safe_max == 0 {
            0
        } else {
            cfg.vram_cap_mib.unwrap_or(vram_default).min(vram_safe_max)
        },
        vram_safe_max_mib: vram_safe_max,
        max_concurrent: cfg.max_concurrent.clamp(1, 8),
        parallel_answers: live_models
            .iter()
            .find(|m| Some(&m.id) == default_model.as_ref())
            .and_then(|m| m.parallel),
        idle_unload_seconds: cfg.idle_unload_seconds.min(3600),
    };

    let today = state.now().div_euclid(86_400);
    let (device_rows, usage_map) = state
        .store
        .run(move |conn| {
            let devs = store::devices(conn, None)?;
            let usage = store::ai_usage_summary(conn, today)?;
            Ok((devs, usage))
        })
        .await?;

    let devices: Vec<AiDeviceUsage> = device_rows
        .into_iter()
        .filter(|d| !d.features.contains(&DeviceFeature::Peer))
        .map(|d| {
            let (db_today, db_7d, db_total) = usage_map.get(&d.id).copied().unwrap_or((0, 0, 0));
            let mem_today = state.ai.requests_today(&d.id, state.now());
            let today_count = db_today.max(mem_today);
            AiDeviceUsage {
                id: d.id,
                name: d.name,
                account: d.account,
                allowed: d.features.contains(&DeviceFeature::Ai),
                requests_today: today_count,
                requests_7d: db_7d.max(today_count),
                requests_total: db_total.max(today_count),
            }
        })
        .collect();

    let lan_view = AiLanAccess {
        enabled: lan.enabled && lan.key_hash_hex.is_some(),
        has_key: lan.key_hash_hex.is_some(),
        key_prefix: lan.key_prefix,
        created_at: lan.created_at,
        endpoint_url: "/api/v1/ai/v1".to_owned(),
    };

    let sync_note = state.ai.sync_note();
    Ok(AiOverview {
        model_pool: target.as_ref().map(|t| t.label.clone()),
        model_pool_id: target.map(|t| t.id),
        available,
        enabled: cfg.enabled,
        default_model,
        hardware: hw,
        default_decision,
        models: model_entries,
        units,
        limits,
        devices,
        lan: lan_view,
        benchmarks,
        sync_note,
    })
}

async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<AiOverview>> {
    Ok(Json(build_overview(&state).await?))
}

async fn update_settings(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    Json(req): Json<AiSettingsUpdate>,
) -> Result<Json<AiOverview>> {
    let _guard = state.ai.config_update.lock().await;
    let mut cfg = load_config(&state).await?;
    if let Some(enabled) = req.enabled {
        cfg.enabled = enabled;
    }
    if let Some(backend) = req.backend_override {
        if !valid_backend_choice(&backend) {
            return Err(Error::bad_request(
                "invalid-backend",
                "backend must be auto, cuda, rocm, sycl, vulkan, or cpu",
            ));
        }
        cfg.backend_override = backend;
    }
    if let Some(model) = req.default_model {
        if model.is_empty() || model.len() > 64 {
            return Err(Error::bad_request("invalid-model", "invalid model id"));
        }
        cfg.default_model = Some(model);
    }
    if let Some(ram) = req.ram_cap_mib {
        if ram < 1024 {
            return Err(Error::bad_request(
                "invalid-ram-cap",
                "RAM cap must be at least 1024 MiB",
            ));
        }
        cfg.ram_cap_mib = Some(ram);
    }
    if let Some(vram) = req.vram_cap_mib {
        cfg.vram_cap_mib = Some(vram);
    }
    if let Some(conc) = req.max_concurrent {
        if !(1..=8).contains(&conc) {
            return Err(Error::bad_request(
                "invalid-concurrency",
                "max concurrent requests must be between 1 and 8",
            ));
        }
        cfg.max_concurrent = conc;
    }
    if let Some(idle) = req.idle_unload_seconds {
        if idle > 3600 {
            return Err(Error::bad_request(
                "invalid-idle-unload",
                "idle unload must be between 0 and 3600 seconds",
            ));
        }
        cfg.idle_unload_seconds = idle;
    }
    if let Some(mb) = req.model_backend {
        if !valid_backend_choice(&mb.backend) {
            return Err(Error::bad_request(
                "invalid-backend",
                "backend must be auto, cuda, rocm, sycl, vulkan, or cpu",
            ));
        }
        if mb.backend == "auto" {
            cfg.model_backends.remove(&mb.model_id);
        } else {
            cfg.model_backends.insert(mb.model_id, mb.backend);
        }
    }
    let hw = state.ai.detect_hardware_cached(false).await?;
    sync_inference_config(&state, &cfg, &hw).await?;
    save_config(&state, &cfg).await?;
    if let Some(conc) = req.max_concurrent {
        let _ = state.ai.service_semaphore(conc);
    }
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-settings",
        client,
        "ok",
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn start_download(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiOverview>> {
    let Some(spec) = CATALOGUE.iter().find(|s| s.id == id) else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "unknown catalogue model",
        ));
    };
    if !is_hex64(spec.sha256) {
        return Err(Error::bad_request(
            "unpinned-model",
            "catalogue model is missing a pinned SHA-256 digest",
        ));
    }
    let cfg = load_config(&state).await?;
    if cfg.pools.contains_key(&id) {
        return Err(Error::bad_request(
            "app-storage",
            "Open the model pool first",
        ));
    }
    answered_models(&state).await.ok_or_else(unavailable)?;
    if !cfg.installed_catalogue.contains_key(&id)
        && let Some(pool) = pools::target(&state).await?
    {
        pools::transfer(&state, &id, pool, None, false).await?;
        audit(
            &state,
            Some(admin.0.account.name),
            "ai-download-model",
            client,
            "ok",
        )
        .await;
        return Ok(Json(build_overview(&state).await?));
    }
    let dir = state.ai.models_storage_dir()?;
    discard_download_parts(&dir).map_err(Error::internal)?;
    let dir_lock = std::fs::File::open(&dir).map_err(Error::internal)?;
    dir_lock.lock_shared().map_err(Error::internal)?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let already_downloading = {
        let mut dls = state.ai.downloads.lock().expect("ai lock");
        if let Some(existing) = dls.get(&id)
            && existing.progress.status != "failed"
        {
            true
        } else {
            dls.insert(
                id.clone(),
                ActiveDownload {
                    progress: AiDownloadProgress {
                        downloaded_bytes: 0,
                        total_bytes: spec.size_bytes,
                        status: "downloading".to_owned(),
                        error: None,
                    },
                    cancelled: cancelled.clone(),
                },
            );
            false
        }
    };
    if already_downloading {
        return Ok(Json(build_overview(&state).await?));
    }

    let state_bg = state.clone();
    let model_id = id.clone();
    let url = spec.url.to_owned();
    let expected_sha = spec.sha256.to_owned();
    let total_bytes = spec.size_bytes;

    tokio::spawn(async move {
        let _dir_lock = dir_lock;
        let dest = dir.join(format!("{model_id}.gguf"));
        let tmp = dir.join(format!(".{model_id}.{}.part", random::token()));
        let (res, _temporary) = match std::fs::File::create_new(&tmp) {
            Ok(file) => {
                let guard = TempFileGuard::new(tmp.clone());
                let result = download_file(
                    &state_bg,
                    &model_id,
                    &url,
                    file,
                    total_bytes,
                    Arc::clone(&cancelled),
                    None,
                )
                .await;
                (result, Some(guard))
            }
            Err(e) => (Err(format!("cannot create file: {e}")), None),
        };
        match res {
            Ok(()) => {
                if let Some(dl) = state_bg
                    .ai
                    .downloads
                    .lock()
                    .expect("ai lock")
                    .get_mut(&model_id)
                    && !cancelled.load(Ordering::Acquire)
                {
                    dl.progress.status = "verifying".to_owned();
                }
                let tmp_c = tmp.clone();
                let verified = tokio::task::spawn_blocking(move || {
                    file_sha256_hex(&tmp_c).ok().map(|got| got == expected_sha)
                })
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if !verified {
                    if let Some(dl) = state_bg
                        .ai
                        .downloads
                        .lock()
                        .expect("ai lock")
                        .get_mut(&model_id)
                    {
                        dl.progress.status = "failed".to_owned();
                        dl.progress.error = Some("SHA-256 verification failed".to_owned());
                    }
                    return;
                }
                let _guard = state_bg.ai.config_update.lock().await;
                if cancelled.load(Ordering::Relaxed) {
                    state_bg
                        .ai
                        .downloads
                        .lock()
                        .expect("ai lock")
                        .remove(&model_id);
                    return;
                }
                let install: Result<()> = async {
                    let mut cfg = load_config(&state_bg).await?;
                    let hw = state_bg.ai.detect_hardware_cached(false).await?;
                    set_shared_model_mode(&tmp).map_err(Error::internal)?;
                    let staged = publish_verified_model(&tmp, &dest, spec.sha256).await?;
                    cfg.keep_default(&model_id);
                    cfg.installed_catalogue
                        .insert(model_id.clone(), dest.to_string_lossy().into_owned());
                    sync_inference_config(&state_bg, &cfg, &hw).await?;
                    if let Some(mut staged) = staged {
                        staged.disarm();
                    }
                    save_config(&state_bg, &cfg).await
                }
                .await;
                let mut downloads = state_bg.ai.downloads.lock().expect("ai lock");
                match install {
                    Ok(()) => {
                        downloads.remove(&model_id);
                    }
                    Err(e) => {
                        if let Some(dl) = downloads.get_mut(&model_id) {
                            dl.progress.status = "failed".to_owned();
                            dl.progress.error = Some(e.message.to_string());
                        }
                    }
                }
            }
            Err(msg) => {
                if cancelled.load(Ordering::Relaxed) {
                    state_bg
                        .ai
                        .downloads
                        .lock()
                        .expect("ai lock")
                        .remove(&model_id);
                } else if let Some(dl) = state_bg
                    .ai
                    .downloads
                    .lock()
                    .expect("ai lock")
                    .get_mut(&model_id)
                {
                    dl.progress.status = "failed".to_owned();
                    dl.progress.error = Some(msg);
                }
            }
        }
    });

    audit(
        &state,
        Some(admin.0.account.name),
        "ai-download-model",
        client,
        "ok",
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn publish_verified_model(
    tmp: &Path,
    dest: &Path,
    expected: &'static str,
) -> Result<Option<TempFileGuard>> {
    match std::fs::hard_link(tmp, dest) {
        Ok(()) => Ok(Some(TempFileGuard::new(dest.to_path_buf()))),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let path = dest.to_path_buf();
            let verified = tokio::task::spawn_blocking(move || {
                std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
                    && file_sha256_hex(&path).is_ok_and(|got| got == expected)
            })
            .await
            .map_err(Error::internal)?;
            if verified {
                Ok(None)
            } else {
                Err(Error::internal(e))
            }
        }
        Err(e) => Err(Error::internal(e)),
    }
}

async fn download_file(
    state: &AppState,
    model_id: &str,
    url: &str,
    mut file: std::fs::File,
    expected_total: u64,
    cancelled: Arc<AtomicBool>,
    source: Option<String>,
) -> std::result::Result<(), String> {
    let state = state.clone();
    let model_id = model_id.to_owned();
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let max_bytes = expected_total;
        let mut reader: Box<dyn Read> = if let Some(path) = source {
            Box::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
        } else {
            let agent = ureq::Agent::config_builder()
                .timeout_connect(Some(CONNECT))
                .timeout_per_read(Some(Duration::from_secs(30)))
                .build()
                .new_agent();
            let resp = agent
                .get(&url)
                .call()
                .map_err(|e| format!("download failed: {e}"))?;
            if let Some(cl) = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                && cl > max_bytes
            {
                return Err("download exceeds expected model size".to_owned());
            }
            Box::new(resp.into_body().into_reader())
        };
        let mut buf = vec![0u8; 256 * 1024];
        let mut downloaded = 0u64;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err("cancelled".to_owned());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("stream error: {e}"))?;
            if n == 0 {
                break;
            }
            let next = downloaded.saturating_add(n as u64);
            if next > max_bytes {
                return Err("download exceeded expected model size".to_owned());
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("write error: {e}"))?;
            downloaded = next;
            if let Some(dl) = state
                .ai
                .downloads
                .lock()
                .expect("ai lock")
                .get_mut(&model_id)
            {
                dl.progress.downloaded_bytes = downloaded;
                dl.progress.total_bytes = max_bytes;
            }
        }
        file.flush().map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| format!("download task failed: {e}"))?
}

async fn cancel_download(
    State(state): State<AppState>,
    _admin: Admin,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiOverview>> {
    {
        let _commit = state.ai.publication.lock().await;
        let mut downloads = state.ai.downloads.lock().expect("ai lock");
        if let Some(dl) = downloads.get_mut(&id) {
            dl.cancelled.store(true, Ordering::Release);
            if dl.progress.status == "failed" {
                downloads.remove(&id);
            } else {
                dl.progress.status = "cancelling".into();
            }
        }
    }
    pools::cancel(&state, &id).await;
    {
        let _guard = state.ai.config_update.lock().await;
        let mut cfg = load_config(&state).await?;
        if cfg.pending.remove(&id).is_some() {
            save_config(&state, &cfg).await?;
        }
    }
    Ok(Json(build_overview(&state).await?))
}

async fn remove_model(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AiOverview>> {
    let _guard = state.ai.config_update.lock().await;
    let mut cfg = load_config(&state).await?;
    if state
        .ai
        .downloads
        .lock()
        .unwrap()
        .get(&id)
        .is_some_and(|job| job.progress.status != "failed")
    {
        return Err(Error::bad_request(
            "busy",
            "A model transfer is in progress",
        ));
    }
    let previous = cfg.clone();
    cfg.pools.remove(&id);
    cfg.pending.remove(&id);
    let removed_path = cfg
        .installed_catalogue
        .remove(&id)
        .or_else(|| cfg.custom_models.remove(&id).map(|m| m.path));
    let Some(path) = removed_path else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "model is not installed",
        ));
    };
    if cfg.default_model.as_deref() == Some(id.as_str()) {
        cfg.default_model = None;
    }
    cfg.model_backends.remove(&id);
    let hw = state.ai.detect_hardware_cached(false).await?;
    sync_inference_config(&state, &cfg, &hw).await?;
    pools::remove(&state, &previous, &id).await?;
    save_config(&state, &cfg).await?;
    if Path::new(&path).parent() == Some(state.ai.models_dir.as_path()) {
        let _ = std::fs::remove_file(path);
    }
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-remove-model",
        client,
        "ok",
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

fn sanitize_model_id(raw: &str) -> String {
    let base = raw
        .trim()
        .strip_suffix(".gguf")
        .unwrap_or(raw.trim())
        .to_ascii_lowercase();
    let id: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let id = id.trim_matches('-').chars().take(60).collect::<String>();
    if id.is_empty() {
        format!("custom-{}", &random::token()[..8])
    } else {
        id
    }
}

async fn import_model(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<AiOverview>> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let dir = state.ai.models_storage_dir()?;
    let space = |bytes: u64| -> Result<()> {
        let disk = nix::sys::statvfs::statvfs(&dir).map_err(Error::internal)?;
        if bytes > disk.blocks_available().saturating_mul(disk.fragment_size()) {
            return Err(Error::bad_request(
                "model-staging-space",
                "Not enough space on the system drive to import this model.",
            ));
        }
        Ok(())
    };
    let tmp = dir.join(format!(".import-{}.part", random::token()));
    let lease = Lease::new(&state, &admin.0);
    let body = Body::from_stream(lease.clone().stream(body.into_data_stream()));
    let mut tmp_guard = TempFileGuard::new(tmp.clone());

    // Always stage into a temporary file inside `models_dir`, validate GGUF
    // before moving to the final destination, and clean up on any failure.
    let (requested_title, file_stem, sha256) = if ct.starts_with("application/json") {
        let mut raw = Vec::new();
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|_| Error::bad_request("read-error", "failed to read request body"))?;
            if raw.len().saturating_add(chunk.len()) > MAX_IMPORT_JSON_BYTES {
                return Err(Error::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload-too-large",
                    "import request body too large",
                ));
            }
            raw.extend_from_slice(&chunk);
        }
        let req: AiImportPathRequest = serde_json::from_slice(&raw)
            .map_err(|_| Error::bad_request("invalid-json", "expected { path, title? }"))?;
        let src = PathBuf::from(req.path.trim());
        if !src.is_absolute() || !src.is_file() {
            return Err(Error::bad_request(
                "invalid-path",
                "specify an absolute path to an existing .gguf file",
            ));
        }
        space(src.metadata().map_err(Error::internal)?.len())?;
        // Validate source header before copying gigabytes of data.
        ai_hardware::probe_gguf(&src).map_err(|msg| Error::bad_request("invalid-gguf", msg))?;
        let stem = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("custom.gguf")
            .to_owned();
        let tmp_copy = tmp.clone();
        let src_copy = src.clone();
        let sha = tokio::task::spawn_blocking(move || -> std::result::Result<String, String> {
            use std::io::{Read, Write};
            let mut input =
                std::fs::File::open(&src_copy).map_err(|e| format!("cannot open source: {e}"))?;
            let mut out = std::fs::File::create(&tmp_copy)
                .map_err(|e| format!("cannot create staging file: {e}"))?;
            let mut hasher = sha2::Sha256::new();
            let mut buf = vec![0u8; 1 << 20];
            let mut copied = 0u64;
            loop {
                let n = input
                    .read(&mut buf)
                    .map_err(|e| format!("read error: {e}"))?;
                if n == 0 {
                    break;
                }
                copied = copied.saturating_add(n as u64);
                if copied > MAX_UPLOAD_BYTES {
                    return Err("model file exceeds maximum allowed size".to_owned());
                }
                out.write_all(&buf[..n])
                    .map_err(|e| format!("write error: {e}"))?;
                hasher.update(&buf[..n]);
            }
            out.flush().map_err(|e| e.to_string())?;
            Ok(hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect())
        })
        .await
        .map_err(Error::internal)?
        .map_err(|msg| Error::bad_request("import-failed", msg))?;
        (req.title, stem, sha)
    } else {
        let length = headers
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        if let Some(size) = length {
            space(size)?;
        }
        let filename = headers
            .get("x-model-filename")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("custom.gguf")
            .to_owned();
        if !filename.to_ascii_lowercase().ends_with(".gguf") {
            return Err(Error::bad_request(
                "invalid-format",
                "only .gguf model files can be imported",
            ));
        }
        let mut out = tokio::fs::File::create(&tmp)
            .await
            .map_err(Error::internal)?;
        let mut hasher = sha2::Sha256::new();
        let mut received = 0u64;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|_| Error::bad_request("upload-error", "failed while streaming upload"))?;
            received = received.saturating_add(chunk.len() as u64);
            if received > MAX_UPLOAD_BYTES {
                return Err(Error::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload-too-large",
                    "uploaded model exceeds maximum allowed size",
                ));
            }
            if length.is_none() {
                space(chunk.len() as u64)?;
            }
            tokio::io::AsyncWriteExt::write_all(&mut out, &chunk)
                .await
                .map_err(Error::internal)?;
            hasher.update(&chunk);
        }
        tokio::io::AsyncWriteExt::flush(&mut out)
            .await
            .map_err(Error::internal)?;
        drop(out);
        let sha: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (None, filename, sha)
    };

    let tmp_probe = tmp.clone();
    let meta = tokio::task::spawn_blocking(move || ai_hardware::probe_gguf(&tmp_probe))
        .await
        .map_err(Error::internal)?
        .map_err(|msg| Error::bad_request("invalid-gguf", msg))?;

    let id = sanitize_model_id(
        requested_title
            .as_deref()
            .or(meta.name.as_deref())
            .unwrap_or(&file_stem),
    );
    let id = if CATALOGUE.iter().any(|spec| spec.id == id) {
        format!("custom-{id}")
    } else {
        id
    };
    let title = requested_title
        .filter(|t| !t.trim().is_empty())
        .or(meta.name)
        .unwrap_or_else(|| id.clone());

    let _guard = state.ai.config_update.lock().await;
    let mut cfg = load_config(&state).await?;
    let dest = dir.join(format!("{id}.gguf"));
    if cfg.custom_models.contains_key(&id)
        || cfg.installed_catalogue.contains_key(&id)
        || dest.exists()
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "model-exists",
            format!("a model named '{id}' is already installed"),
        ));
    }
    lease.check().await?;
    set_shared_model_mode(&tmp).map_err(Error::internal)?;
    std::fs::rename(&tmp, &dest).map_err(Error::internal)?;
    tmp_guard.disarm();
    let mut staged = TempFileGuard::new(dest.clone());

    cfg.custom_models.insert(
        id.clone(),
        StoredCustomModel {
            id: id.clone(),
            title,
            architecture: meta.architecture,
            size_bytes: meta.size_bytes,
            estimated_memory_mib: meta.estimated_memory_mib,
            context_length: meta.context_length,
            supports_reasoning: meta.supports_reasoning,
            supports_embeddings: meta.supports_embeddings,
            path: dest.to_string_lossy().into_owned(),
            sha256,
        },
    );
    let hw = state.ai.detect_hardware_cached(false).await?;
    sync_inference_config(&state, &cfg, &hw).await?;
    staged.disarm();
    save_config(&state, &cfg).await?;
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-import-model",
        client,
        "ok",
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn set_device_access(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<AiDeviceAccessUpdate>,
) -> Result<Json<AiOverview>> {
    let device_id = id.clone();
    let updated = state
        .store
        .run(move |conn| {
            let Some(dev) = store::device(conn, &device_id)?
                .filter(|d| !d.features.contains(&DeviceFeature::Peer))
            else {
                return Ok(false);
            };
            let mut features = dev.features;
            if req.allowed {
                if !features.contains(&DeviceFeature::Ai) {
                    features.push(DeviceFeature::Ai);
                }
            } else {
                features.retain(|f| *f != DeviceFeature::Ai);
            }
            store::set_device_features(conn, &device_id, &features)?;
            store::set_device_ai_blocked(conn, &device_id, !req.allowed)?;
            Ok(true)
        })
        .await?;
    if !updated {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "paired device not found",
        ));
    }
    let _ = state.updates.send(Update::Devices);
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-device-access",
        client,
        if req.allowed { "allow" } else { "revoke" },
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn generate_lan_key(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
) -> Result<Json<AiLanKeyCreated>> {
    let raw_key = format!("enz_sk_{}", random::token());
    let prefix = format!("{}…", &raw_key[..14]);
    let hash = sha256_hex(raw_key.as_bytes());
    let now = state.now();
    let lan = StoredLan {
        enabled: true,
        key_hash_hex: Some(hash),
        key_prefix: Some(prefix.clone()),
        created_at: Some(now),
    };
    save_lan(&state, &lan).await?;
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-lan-key-create",
        client,
        "ok",
    )
    .await;
    Ok(Json(AiLanKeyCreated {
        api_key: raw_key,
        lan: AiLanAccess {
            enabled: true,
            has_key: true,
            key_prefix: Some(prefix),
            created_at: Some(now),
            endpoint_url: "/api/v1/ai/v1".to_owned(),
        },
    }))
}

async fn toggle_lan_access(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    Json(req): Json<AiLanToggle>,
) -> Result<Json<AiOverview>> {
    let mut lan = load_lan(&state).await?;
    if req.enabled && lan.key_hash_hex.is_none() {
        return Err(Error::bad_request(
            "lan-key-required",
            "generate a LAN API key before enabling LAN access",
        ));
    }
    lan.enabled = req.enabled;
    save_lan(&state, &lan).await?;
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-lan-toggle",
        client,
        if req.enabled { "enabled" } else { "disabled" },
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn revoke_lan_key(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
) -> Result<Json<AiOverview>> {
    save_lan(&state, &StoredLan::default()).await?;
    audit(
        &state,
        Some(admin.0.account.name),
        "ai-lan-key-revoke",
        client,
        "ok",
    )
    .await;
    Ok(Json(build_overview(&state).await?))
}

async fn verify_lan_key(state: &AppState, client: &str, headers: &HeaderMap) -> Result<()> {
    let cfg = load_config(state).await?;
    if !cfg.enabled {
        return Err(disabled_err());
    }
    let lan = load_lan(state).await?;
    if !lan.enabled {
        return Err(Error::forbidden("LAN AI API access is disabled"));
    }
    let keys = vec![format!("lan-ai:{client}")];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate-limited",
            format!("too many failed API key attempts; retry in {wait}s"),
        ));
    }
    let Some(expected) = lan.key_hash_hex else {
        state.limiter.fail(&keys, now);
        return Err(Error::unauthorized());
    };
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        state.limiter.fail(&keys, now);
        return Err(Error::unauthorized());
    };
    let digest = sha256_hex(token.trim().as_bytes());
    let ok: bool = subtle::ConstantTimeEq::ct_eq(expected.as_bytes(), digest.as_bytes()).into();
    if !ok {
        state.limiter.fail(&keys, now);
        return Err(Error::unauthorized());
    }
    state.limiter.succeed(&keys);
    Ok(())
}

async fn run_benchmark(
    State(state): State<AppState>,
    admin: Admin,
    Client(client): Client,
    Json(req): Json<AiBenchmarkRequest>,
) -> Result<Json<AiBenchmarkResult>> {
    let cfg = load_config(&state).await?;
    let overview_before = build_overview(&state).await?;
    let model = req
        .model
        .or(overview_before.default_model.clone())
        .unwrap_or_else(|| CATALOGUE[0].id.to_owned());
    if cfg.pools.contains_key(&model)
        && !overview_before
            .models
            .iter()
            .any(|m| m.id == model && m.installed)
    {
        return Err(unavailable());
    }
    let wanted = req
        .backend
        .as_deref()
        .unwrap_or_else(|| cfg.backend_for(Some(&model)));
    if !valid_backend_choice(wanted) {
        return Err(Error::bad_request(
            "invalid-backend",
            "unknown processing unit",
        ));
    }
    let memory = overview_before
        .models
        .iter()
        .find(|m| m.id == model)
        .map_or(2400, |m| m.estimated_memory_mib);
    let decision = ai_hardware::recommend_backend(
        &overview_before.hardware,
        memory,
        Some(wanted),
        ram_cap(&cfg, &overview_before.hardware),
        cfg.vram_cap_mib,
    );
    let backend_choice = decision.backend;
    let unit_label = decision.unit_label;
    let _backend = select_backend(&state.ai, wanted).await?;

    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let prompt_body = serde_json::json!({
        "model": model,
        "messages": [
            {"role": "user", "content": "Explain in one clear paragraph how local AI inference benefits from dedicated GPU memory bandwidth compared to CPU memory."}
        ],
        "max_tokens": 64,
        "temperature": 0.0,
        "stream": false
    });
    let payload = Bytes::from(serde_json::to_vec(&prompt_body).map_err(Error::internal)?);
    let started = Instant::now();
    let response = forward(
        &socket,
        "POST",
        "/v1/chat/completions",
        Some(HeaderValue::from_static("application/json")),
        payload,
    )
    .await?;
    let ok = response.status().is_success();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|_| unavailable())?
        .to_bytes();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    if parsed["error"]["code"] == "model-out-of-memory" {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ai-out-of-memory",
            "the model needs more memory than Local AI may use",
        ));
    }
    if !ok {
        return Err(unavailable());
    }

    let prompt_tokens = parsed["timings"]["prompt_n"]
        .as_u64()
        .or_else(|| parsed["usage"]["prompt_tokens"].as_u64())
        .unwrap_or(32);
    let generated_tokens = parsed["timings"]["predicted_n"]
        .as_u64()
        .or_else(|| parsed["usage"]["completion_tokens"].as_u64())
        .unwrap_or(64);
    let prompt_ms = parsed["timings"]["prompt_ms"]
        .as_f64()
        .unwrap_or(elapsed_ms * 0.2)
        .max(1.0);
    let gen_ms = parsed["timings"]["predicted_ms"]
        .as_f64()
        .unwrap_or(elapsed_ms * 0.8)
        .max(1.0);
    let prompt_tps = parsed["timings"]["prompt_per_second"]
        .as_f64()
        .unwrap_or_else(|| (prompt_tokens as f64) * 1000.0 / prompt_ms);
    let generation_tps = parsed["timings"]["predicted_per_second"]
        .as_f64()
        .unwrap_or_else(|| (generated_tokens as f64) * 1000.0 / gen_ms);

    let result = AiBenchmarkResult {
        model: model.clone(),
        backend: backend_choice,
        unit_label,
        prompt_tokens,
        generated_tokens,
        prompt_tps: (prompt_tps * 10.0).round() / 10.0,
        generation_tps: (generation_tps * 10.0).round() / 10.0,
        ttft_ms: (prompt_ms * 10.0).round() / 10.0,
        peak_memory_mib: memory,
        measured_at: state.now(),
    };

    let mut rows = load_benchmarks(&state).await?;
    rows.retain(|r| !(r.model == result.model && r.backend == result.backend));
    rows.insert(0, result.clone());
    rows.truncate(12);
    save_benchmarks(&state, &rows).await?;

    audit(
        &state,
        Some(admin.0.account.name),
        "ai-benchmark",
        client,
        "ok",
    )
    .await;
    Ok(Json(result))
}

async fn visible_models(state: &AppState) -> Result<Response> {
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let cfg = load_config(state).await?;
    if !cfg.pools.is_empty() {
        let live = pools::ready(state, &cfg).await.ok_or_else(unavailable)?;
        if !state.ai.pool_models.load(Ordering::Acquire) {
            return Ok(Json(serde_json::json!({"object":"list","data":live.into_iter().map(|m|serde_json::json!({"id":m.id,"object":"model"})).collect::<Vec<_>>()})).into_response());
        }
    }
    let response = forward(&socket, "GET", "/v1/models", None, Bytes::new()).await?;
    relay(response, Vec::new())
}

async fn list_models(State(state): State<AppState>, auth: DeviceAuth) -> Result<Response> {
    auth.require(DeviceFeature::Ai)?;
    if !load_config(&state).await?.enabled {
        return Err(disabled_err());
    }
    visible_models(&state).await
}

async fn lan_models(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
) -> Result<Response> {
    verify_lan_key(&state, &client, &headers).await?;
    visible_models(&state).await
}

async fn lan_chat(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    verify_lan_key(&state, &client, &headers).await?;
    turn(&state, "lan", "/v1/chat/completions", headers, body).await
}

async fn lan_embeddings(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    verify_lan_key(&state, &client, &headers).await?;
    turn(&state, "lan", "/v1/embeddings", headers, body).await
}

async fn lan_transcribe(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    verify_lan_key(&state, &client, &headers).await?;
    turn(&state, "lan", "/v1/audio/transcriptions", headers, body).await
}

/// The endpoint apps use, on its own plain-HTTP listener on the host:
/// `{{ai_url}}` in a template. Each app authenticates with its own token.
pub fn app_routes(state: AppState) -> Router {
    Router::new()
        .route("/v1/models", get(app_models))
        .route("/v1/chat/completions", post(app_chat))
        .route("/v1/embeddings", post(app_embeddings))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(axum::middleware::from_fn(only_from_containers))
        .with_state(state)
}

/// The apps' AI endpoint as served: plain HTTP for apps' containers only.
pub fn app_service(
    state: AppState,
) -> axum::extract::connect_info::IntoMakeServiceWithConnectInfo<Router, std::net::SocketAddr> {
    app_routes(state).into_make_service_with_connect_info::<std::net::SocketAddr>()
}

fn container_networks() -> Vec<(std::net::Ipv4Addr, u32)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| crate::tls::is_virtual_bridge(&i.name))
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some((v4.ip, u32::from(v4.netmask).count_ones())),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect()
}

/// Whether `peer` is this machine or inside one of `networks`.
pub fn from_container(peer: std::net::IpAddr, networks: &[(std::net::Ipv4Addr, u32)]) -> bool {
    let peer = match peer {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => std::net::IpAddr::V4(v4),
            None => return v6.is_loopback(),
        },
        v4 => v4,
    };
    let std::net::IpAddr::V4(peer) = peer else {
        return false;
    };
    if peer.is_loopback() {
        return true;
    }
    networks.iter().any(|(network, prefix)| {
        let mask = if *prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix.min(&32))
        };
        *prefix >= 8 && (u32::from(peer) & mask) == (u32::from(*network) & mask)
    })
}

async fn only_from_containers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    match peer {
        Some(ip) if from_container(ip, &container_networks()) => next.run(request).await,
        _ => Error::forbidden("only apps on this server can use this").into_response(),
    }
}

async fn app_for(state: &AppState, headers: &HeaderMap) -> Result<String> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(Error::unauthorized)?;
    let digest = sha256_hex(token.trim().as_bytes());
    let find = |tokens: &HashMap<String, String>| {
        tokens
            .iter()
            .find(|(_, d)| subtle::ConstantTimeEq::ct_eq(d.as_bytes(), digest.as_bytes()).into())
            .map(|(id, _)| id.clone())
    };
    let now = state.now();
    {
        // Known tokens are asked for again too, so a removed app's token ends.
        let cached = state.ai.app_tokens.lock().expect("ai lock");
        if (0..10).contains(&(now - cached.0)) {
            return find(&cached.1).ok_or_else(Error::unauthorized);
        }
    }
    let fresh = state.system.query("app-ai-tokens").await;
    let mut cached = state.ai.app_tokens.lock().expect("ai lock");
    cached.0 = now;
    // While the root service cannot answer, no app is removed either.
    if let Some(tokens) = fresh.ok().and_then(|v| serde_json::from_value(v).ok()) {
        cached.1 = tokens;
    }
    find(&cached.1).ok_or_else(Error::unauthorized)
}

async fn app_models(State(state): State<AppState>, headers: HeaderMap) -> Result<Response> {
    app_for(&state, &headers).await?;
    if !load_config(&state).await?.enabled {
        return Err(disabled_err());
    }
    visible_models(&state).await
}

async fn app_chat(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let app = app_for(&state, &headers).await?;
    turn(
        &state,
        &format!("app:{app}"),
        "/v1/chat/completions",
        headers,
        body,
    )
    .await
}

async fn app_embeddings(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let app = app_for(&state, &headers).await?;
    turn(
        &state,
        &format!("app:{app}"),
        "/v1/embeddings",
        headers,
        body,
    )
    .await
}

async fn chat(
    State(state): State<AppState>,
    auth: DeviceAuth,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    queued(&state, &auth, "/v1/chat/completions", headers, body).await
}

async fn embeddings(
    State(state): State<AppState>,
    auth: DeviceAuth,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    queued(&state, &auth, "/v1/embeddings", headers, body).await
}

async fn transcribe(
    State(state): State<AppState>,
    auth: DeviceAuth,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    queued(&state, &auth, "/v1/audio/transcriptions", headers, body).await
}

/// The text models that can answer now, by id and title, and the default one. An error says
/// that Local AI is off, gives no answer or may use too little memory for any of them.
pub(crate) async fn chat_models(
    state: &AppState,
) -> Result<(Vec<(String, String)>, Option<String>)> {
    let cfg = load_config(state).await?;
    if !cfg.enabled {
        return Err(disabled_err());
    }
    let none = cfg.installed_catalogue.is_empty() && cfg.custom_models.is_empty();
    let live = match pools::ready(state, &cfg).await {
        Some(live) => live,
        None if none => Vec::new(),
        None => return Err(unavailable()),
    };
    let title = |id: &str| {
        let spec = CATALOGUE.iter().find(|spec| spec.id == id);
        spec.map(|spec| spec.title.to_owned())
            .or_else(|| cfg.custom_models.get(id).map(|own| own.title.clone()))
    };
    // Others, such as one for speech, have no title here.
    let models: Vec<_> = live
        .into_iter()
        .filter_map(|model| Some((title(&model.id)?, model.id)))
        .map(|(title, id)| (id, title))
        .collect();
    let hw = state.ai.detect_hardware_cached(false).await?;
    let (mut fitting, mut capped) = (Vec::new(), None);
    for model in &models {
        match fits(&cfg, &hw, &model.0) {
            Ok(()) => fitting.push(model.clone()),
            Err(e) if e.code == "ai-memory-cap" => capped = Some(e),
            Err(_) => {}
        }
    }
    let models = match capped {
        Some(e) if fitting.is_empty() => return Err(e),
        // Asked all the same, a model that is too large for this server says so.
        _ if fitting.is_empty() => models,
        _ => fitting,
    };
    let default = cfg
        .default_model
        .filter(|id| models.iter().any(|(known, _)| known == id))
        .or_else(|| models.first().map(|(id, _)| id.clone()));
    Ok((models, default))
}

/// Asks a model for `client`, with the same limits as every other request.
pub(crate) async fn ask(
    state: &AppState,
    client: &str,
    body: &serde_json::Value,
) -> Result<Response> {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let body = Bytes::from(body.to_string());
    turn(state, client, "/v1/chat/completions", headers, body).await
}

async fn queued(
    state: &AppState,
    auth: &DeviceAuth,
    path: &str,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    auth.require(DeviceFeature::Ai)?;
    turn(state, &auth.device.id, path, headers, body).await
}

async fn turn(
    state: &AppState,
    client: &str,
    path: &str,
    headers: HeaderMap,
    mut body: Bytes,
) -> Result<Response> {
    let cfg = load_config(state).await?;
    if !cfg.enabled {
        return Err(disabled_err());
    }
    let mut wanted = None;
    if matches!(path, "/v1/chat/completions" | "/v1/embeddings") {
        let request = serde_json::from_slice::<serde_json::Value>(&body).ok();
        let mut requested_model = request
            .as_ref()
            .and_then(|v| v.get("model")?.as_str().map(str::to_owned))
            .or_else(|| cfg.default_model.clone());
        if !cfg.pools.is_empty()
            && let Some(mut request) = request.filter(|v| v.is_object() && v["model"].is_null())
        {
            let model = match requested_model {
                Some(model) => model,
                None => pools::fallback(state, &cfg).await?,
            };
            request["model"] = model.clone().into();
            body = Bytes::from(request.to_string());
            requested_model = Some(model);
        }
        let effective = cfg.backend_for(requested_model.as_deref());
        wanted = Some(effective);
        if let Some(model_id) = requested_model {
            if let Some(pool) = cfg.pools.get(&model_id)
                && !pools::ready(state, &cfg)
                    .await
                    .is_some_and(|live| live.iter().any(|m| m.id == model_id))
            {
                return Err(Error::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "app-storage",
                    format!("Model unavailable on {}", pool.label),
                ));
            }
            let hw = state.ai.detect_hardware_cached(false).await?;
            fits(&cfg, &hw, &model_id)?;
        }
    }
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let service_sem = state.ai.service_semaphore(cfg.max_concurrent);
    let turn = tokio::time::timeout(ANSWER, async {
        let device = state
            .ai
            .device_turn(client)
            .acquire_owned()
            .await
            .map_err(Error::internal)?;
        let service = service_sem.acquire_owned().await.map_err(Error::internal)?;
        let backend = match wanted {
            Some(wanted) => Some(select_backend(&state.ai, wanted).await?),
            None => None,
        };
        Ok::<_, Error>((device, service, backend))
    })
    .await
    .map_err(|_| unavailable())??;
    let now = state.now();
    state.ai.count(client, now);
    let day = now.div_euclid(86_400);
    let client_id = client.to_owned();
    let _ = state
        .store
        .run(move |conn| store::record_ai_usage(conn, &client_id, day))
        .await;
    let content_type = headers.get(header::CONTENT_TYPE).cloned();
    let response = forward(&socket, "POST", path, content_type, body).await?;
    relay(response, vec![turn])
}

type Turn = (
    tokio::sync::OwnedSemaphorePermit,
    tokio::sync::OwnedSemaphorePermit,
    Option<Backend>,
);

fn relay(response: hyper::Response<hyper::body::Incoming>, turns: Vec<Turn>) -> Result<Response> {
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    let stream = response.into_body().into_data_stream().map(move |chunk| {
        let _held = &turns;
        chunk
    });
    let mut out = Response::new(Body::from_stream(stream));
    *out.status_mut() = status;
    if let Some(content_type) = content_type {
        out.headers_mut().insert(header::CONTENT_TYPE, content_type);
    }
    Ok(out)
}

#[cfg(test)]
mod container_tests {
    use super::*;

    fn only_this_machine_and_its_container_networks() {
        let networks = [
            ("172.17.0.1".parse().unwrap(), 16),
            ("172.20.0.1".parse().unwrap(), 16),
        ];
        for ok in [
            "127.0.0.1",
            "172.17.0.2",
            "172.20.5.9",
            "::1",
            "::ffff:172.17.0.3",
        ] {
            assert!(from_container(ok.parse().unwrap(), &networks), "{ok}");
        }
        for refused in [
            "192.168.1.20",
            "172.18.0.2",
            "10.0.0.5",
            "fd00::5",
            "::ffff:192.168.1.20",
        ] {
            assert!(
                !from_container(refused.parse().unwrap(), &networks),
                "{refused}"
            );
        }
        assert!(!from_container(
            "192.168.1.20".parse().unwrap(),
            &[("0.0.0.0".parse().unwrap(), 0)]
        ));
    }

    #[tokio::test]
    async fn lan_access_requires_a_local_network_and_a_valid_key() {
        let (state, time) = AppState::for_tests(None);
        let headers = HeaderMap::new();
        assert!(
            verify_lan_key(&state, "192.168.1.50", &headers)
                .await
                .is_err()
        );

        let raw_key = format!("enz_sk_{}", random::token());
        save_lan(
            &state,
            &StoredLan {
                enabled: true,
                key_hash_hex: Some(sha256_hex(raw_key.as_bytes())),
                key_prefix: Some("enz_sk_test…".into()),
                created_at: Some(state.now()),
            },
        )
        .await
        .unwrap();

        let mut good = HeaderMap::new();
        good.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {raw_key}")).unwrap(),
        );
        assert!(verify_lan_key(&state, "192.168.1.50", &good).await.is_ok());

        let mut bad = HeaderMap::new();
        bad.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer enz_sk_wrong"),
        );
        for _ in 0..5 {
            let err = verify_lan_key(&state, "192.168.1.50", &bad)
                .await
                .unwrap_err();
            assert_eq!(err.status, StatusCode::UNAUTHORIZED);
        }
        let limited = verify_lan_key(&state, "192.168.1.50", &bad)
            .await
            .unwrap_err();
        assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.code, "rate-limited");

        time.fetch_add(10, std::sync::atomic::Ordering::SeqCst);
        assert!(verify_lan_key(&state, "192.168.1.50", &good).await.is_ok());
        only_this_machine_and_its_container_networks();
    }

    fn minimal_gguf(arch: &str, name: Option<&str>) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // tensors
        let kv_count = if name.is_some() { 2u64 } else { 1u64 };
        buf.extend_from_slice(&kv_count.to_le_bytes());
        let write_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        };
        write_str(&mut buf, "general.architecture");
        buf.extend_from_slice(&8u32.to_le_bytes());
        write_str(&mut buf, arch);
        if let Some(n) = name {
            write_str(&mut buf, "general.name");
            buf.extend_from_slice(&8u32.to_le_bytes());
            write_str(&mut buf, n);
        }
        buf
    }

    fn gguf_probe_rejects_malicious_headers_and_parses_valid() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.gguf");
        std::fs::write(&bad, b"NOT_A_GGUF_FILE_AT_ALL_123456").unwrap();
        assert!(ai_hardware::probe_gguf(&bad).is_err());

        let bad_ver = dir.path().join("bad_ver.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&99u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        std::fs::write(&bad_ver, &buf).unwrap();
        assert!(ai_hardware::probe_gguf(&bad_ver).is_err());

        let bad_kv = dir.path().join("bad_kv.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&200_000u64.to_le_bytes());
        std::fs::write(&bad_kv, &buf).unwrap();
        assert!(ai_hardware::probe_gguf(&bad_kv).is_err());

        let deep = dir.path().join("deep.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&1u64.to_le_bytes());
        buf.extend_from_slice(&1u64.to_le_bytes());
        buf.push(b'x');
        for _ in 0..10 {
            buf.extend_from_slice(&9u32.to_le_bytes()); // array
            buf.extend_from_slice(&9u32.to_le_bytes()); // inner = array
            buf.extend_from_slice(&1u64.to_le_bytes()); // count = 1
        }
        buf.extend_from_slice(&4u32.to_le_bytes()); // u32
        buf.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&deep, &buf).unwrap();
        assert!(ai_hardware::probe_gguf(&deep).is_err());

        let huge_arr = dir.path().join("huge_arr.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&1u64.to_le_bytes());
        buf.extend_from_slice(&1u64.to_le_bytes());
        buf.push(b'a');
        buf.extend_from_slice(&9u32.to_le_bytes()); // array
        buf.extend_from_slice(&0u32.to_le_bytes()); // u8
        buf.extend_from_slice(&((1u64 << 20) + 5).to_le_bytes());
        std::fs::write(&huge_arr, &buf).unwrap();
        assert!(ai_hardware::probe_gguf(&huge_arr).is_err());

        let good = dir.path().join("good.gguf");
        std::fs::write(&good, minimal_gguf("qwen35", Some("Qwen3.5 Test"))).unwrap();
        let meta = ai_hardware::probe_gguf(&good).unwrap();
        assert_eq!(meta.architecture, "qwen35");
        assert_eq!(meta.name.as_deref(), Some("Qwen3.5 Test"));
    }

    async fn make_session(
        state: &AppState,
        name: &str,
        role: enzimos_server_protocol::Role,
    ) -> (String, String) {
        let name_s = name.to_owned();
        let account_id = state
            .store
            .run(move |conn| store::insert_account(conn, &name_s, role, "hash", 0))
            .await
            .unwrap();
        let token = random::token();
        let csrf = random::token();
        let hash: [u8; 32] = sha2::Sha256::digest(token.as_bytes()).into();
        let csrf_c = csrf.clone();
        let now = state.now();
        state
            .store
            .run(move |conn| {
                store::insert_session(conn, &hash, account_id, &csrf_c, now, "127.0.0.1")
            })
            .await
            .unwrap();
        (format!("{}={token}", crate::auth::COOKIE), csrf)
    }

    #[tokio::test]
    async fn admin_only_routes_reject_unauthenticated_and_member() {
        use axum::http::Request;
        use tower::ServiceExt;

        let (state, _) = AppState::for_tests(None);
        let (member_cookie, member_csrf) =
            make_session(&state, "bob", enzimos_server_protocol::Role::Member).await;
        let app = crate::router(state);

        let r = app
            .clone()
            .oneshot(
                Request::get("/api/v1/ai/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        for (method, uri, body) in [
            ("GET", "/api/v1/ai/overview", ""),
            ("PUT", "/api/v1/ai/settings", r#"{"enabled":false}"#),
            ("POST", "/api/v1/ai/lan-key", ""),
            ("PUT", "/api/v1/ai/devices/dev1", r#"{"allowed":true}"#),
        ] {
            let mut req = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, &member_cookie)
                .header(enzimos_server_protocol::CSRF_HEADER, &member_csrf);
            if !body.is_empty() {
                req = req.header(header::CONTENT_TYPE, "application/json");
            }
            let resp = app
                .clone()
                .oneshot(req.body(Body::from(body.to_owned())).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        }
    }

    #[tokio::test]
    async fn imports_check_headers_and_confine_uploaded_models() {
        use axum::http::Request;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let models_dir = root.path().join("data/models");
        let config_path = root.path().join("config/enzimos/inference.json");
        let sock_path = root.path().join("service.sock");
        std::fs::create_dir_all(&models_dir).unwrap();

        let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
        let applied_payloads: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let applied_bg = applied_payloads.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let applied_c = applied_bg.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.starts_with("POST /v1/config/apply") {
                        if let Some((_, json_part)) = req.split_once("\r\n\r\n")
                            && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_part)
                        {
                            applied_c.lock().unwrap().push(val);
                        }
                        ("200 OK", r#"{"applied":true}"#)
                    } else if req.starts_with("GET /v1/models") {
                        ("200 OK", r#"{"object":"list","data":[]}"#)
                    } else if req.starts_with("POST /v1/chat/completions") {
                        ("200 OK", r#"{"choices":[{"message":{"content":"ok"}}]}"#)
                    } else {
                        ("404 Not Found", r#"{"error":"not found"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let (base_state, _) = AppState::for_tests(None);
        let state = base_state.with_ai_paths(
            Some(sock_path.clone()),
            Some(config_path.clone()),
            Some(models_dir.clone()),
        );
        let (admin_cookie, admin_csrf) =
            make_session(&state, "admin", enzimos_server_protocol::Role::Admin).await;
        let app = crate::router(state.clone());

        let external_dir = tempfile::tempdir().unwrap();
        let external_file = external_dir.path().join("ext-model.gguf");
        std::fs::write(&external_file, minimal_gguf("qwen35", Some("Ext Model"))).unwrap();

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/v1/ai/models/import")
                    .header(header::COOKIE, &admin_cookie)
                    .header(enzimos_server_protocol::CSRF_HEADER, &admin_csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "path": external_file.to_string_lossy(), "title": "ext-model" })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let imported_file = models_dir.join("ext-model.gguf");
        assert!(imported_file.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&imported_file)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }

        // Narrow RPC payload must register ext-model inside models_dir with a 64-hex sha256 and NEVER send runtimes.
        let last = applied_payloads.lock().unwrap().last().cloned().unwrap();
        assert!(
            last.get("runtimes").is_none(),
            "server must never send runtimes"
        );
        let reg_path = last["models"]["ext-model"]["path"].as_str().unwrap();
        assert!(Path::new(reg_path).starts_with(&models_dir));
        assert_eq!(
            last["models"]["ext-model"]["sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );

        let resp = app
            .clone()
            .oneshot(
                Request::post("/api/v1/ai/models/import")
                    .header(header::COOKIE, &admin_cookie)
                    .header(enzimos_server_protocol::CSRF_HEADER, &admin_csrf)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .header("x-model-filename", "ext-model.gguf")
                    .body(Body::from(&b"CORRUPT_NOT_GGUF_DATA_1234567890"[..]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(imported_file.is_file());
        let left_parts: Vec<_> = std::fs::read_dir(&models_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(
            left_parts.is_empty(),
            "temp .part file must be deleted on error"
        );

        let resp = app
            .clone()
            .oneshot(
                Request::put("/api/v1/ai/settings")
                    .header(header::COOKIE, &admin_cookie)
                    .header(enzimos_server_protocol::CSRF_HEADER, &admin_csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ramCapMib":2048,"maxConcurrent":4,"idleUnloadSeconds":120,"defaultModel":"ext-model"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let last = applied_payloads.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last["memory_mib"], 2048);
        assert_eq!(last["max_concurrent"], 4);
        assert_eq!(last["idle_seconds"], 120);
        assert_eq!(last["default_model"], "ext-model");
        assert_eq!(last["memory_policy"]["cap_mib"], 2048);
        let mut cfg = load_config(&state).await.unwrap();
        let mut other = cfg.custom_models["ext-model"].clone();
        other.id = "other".into();
        other.path = models_dir.join("other.gguf").to_string_lossy().into_owned();
        std::fs::copy(&imported_file, &other.path).unwrap();
        cfg.custom_models.insert(other.id.clone(), other);
        cfg.model_backends.insert("other".into(), "cpu".into());
        save_config(&state, &cfg).await.unwrap();
        let hw = state.ai.detect_hardware_cached(false).await.unwrap();
        sync_inference_config(&state, &cfg, &hw).await.unwrap();
        for (model, expected) in [("other", "cpu"), ("ext-model", "auto")] {
            let body = Bytes::from(serde_json::json!({"model":model}).to_string());
            let response = turn(
                &state,
                "client",
                "/v1/chat/completions",
                HeaderMap::new(),
                body,
            )
            .await
            .unwrap();
            assert!(response.status().is_success());
            drop(response);
            let backend = applied_payloads.lock().unwrap().last().unwrap()["backend"].clone();
            assert_eq!(backend, expected);
        }

        let resp = app
            .clone()
            .oneshot(
                Request::delete("/api/v1/ai/models/ext-model")
                    .header(header::COOKIE, &admin_cookie)
                    .header(enzimos_server_protocol::CSRF_HEADER, &admin_csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!imported_file.exists());
        assert!(
            external_file.is_file(),
            "external source must never be deleted"
        );
        gguf_probe_rejects_malicious_headers_and_parses_valid();
    }
}
