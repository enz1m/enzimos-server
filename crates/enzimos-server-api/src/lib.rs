//! The enzimOS Server API: routes, the static web UI and their shared state.

pub mod accounts;
pub mod ai;
pub mod ai_hardware;
pub mod alerts;
pub mod app_names;
pub mod apps;
pub mod auth;
mod automation;
pub mod cloud;
mod cloud_oauth;
pub mod config_backup;
pub mod dashboard;
pub mod devices;
pub mod error;
pub mod files;
mod history;
mod inbox;
mod md_events;
pub mod network;
pub mod peers;
mod random;
mod replication;
pub mod restic;
pub mod seal;
mod sensors;
pub mod serve;
pub mod settings;
pub mod stats;
pub mod storage;
pub mod store;
pub mod system;
pub mod tls;
pub mod trusted;
pub mod updates;
pub mod vms;
pub mod vpn;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use enzimos_server_protocol::{API_PREFIX, Health, TlsInfo};
use tower::{Layer, ServiceExt};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::limiter::Limiter;
use crate::auth::password::Hasher;
use crate::error::Error;
use crate::store::Store;

/// The port paired devices connect to with their certificates.
pub const DEVICE_PORT: u16 = 8443;
/// Largest accepted request body. API requests are small JSON documents.
const BODY_LIMIT: usize = 64 * 1024;
/// File in the state directory holding the first-run setup code; the local
/// console shows it so that only someone at the server can claim it.
pub const SETUP_TOKEN_FILE: &str = "setup-token";

/// Settings the service needs at startup.
#[derive(Debug, Clone)]
pub struct Config {
    /// The built web UI (`index.html` and its assets). Without one the API
    /// still answers and every other path returns 404.
    pub ui_dir: Option<PathBuf>,
    /// Private directory for the database and the setup code.
    pub state_dir: PathBuf,
    /// Directory the local console can read (group `enzimos-console`): the
    /// API copies the CA certificate there and, until the first administrator
    /// exists, the setup code. Nothing else can read it.
    pub console_dir: Option<PathBuf>,
    /// Where devices' backup repositories live: a dataset the root service
    /// mounts here when an administrator sets up backups.
    pub backup_dir: Option<PathBuf>,
    /// The inference service's socket for paired devices' AI requests.
    pub ai_socket: Option<PathBuf>,
    /// Legacy CLI option. Only the inference service writes its configuration.
    pub ai_config: Option<PathBuf>,
    /// Directory where Local AI stores downloaded and imported GGUF models.
    pub ai_models_dir: Option<PathBuf>,
}

/// Where the current time comes from; tests move it by hand.
#[derive(Clone)]
pub enum Clock {
    System,
    Manual(Arc<AtomicI64>),
}

impl Clock {
    pub fn now(&self) -> i64 {
        match self {
            Clock::System => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            Clock::Manual(t) => t.load(Ordering::SeqCst),
        }
    }
}

/// A password step waiting for its second factor: account id, start time,
/// wrong codes so far.
type Pending = HashMap<String, (i64, i64, u32, [u8; 32])>;

/// State shared by every request.
#[derive(Clone)]
pub struct AppState {
    pub(crate) oidc_flows: Arc<Mutex<auth::oidc::Flows>>,
    pub(crate) selection_tickets: Arc<Mutex<files::archive::SelectionTickets>>,
    pub(crate) access_limits: Arc<auth::keys::Limits>,
    pub store: Store,
    pub hasher: Hasher,
    pub limiter: Arc<Limiter>,
    pub pending: Arc<Mutex<Pending>>,
    pub setup_token: Arc<Mutex<Option<String>>>,
    /// Held by first setup or a settings restore while either runs: one
    /// at a time.
    pub(crate) restoring: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the server has its first administrator.
    configured: Arc<std::sync::atomic::AtomicBool>,
    setup_token_paths: Vec<PathBuf>,
    pub clock: Clock,
    ui_dir: Option<PathBuf>,
    pub(crate) console_dir: Option<PathBuf>,
    pub(crate) pki: Option<Arc<tls::Pki>>,
    /// The certificates being served, swapped after a rename.
    pub(crate) cloud: Option<Arc<cloud::Service>>,
    pub(crate) trusted: Option<Arc<trusted::Service>>,
    pub(crate) certificates: Option<Arc<serve::Certificates>>,
    /// Seals share passwords for paired devices.
    pub sealer: Arc<seal::Sealer>,
    /// Pairings waiting for their code.
    pub pairings: Arc<Mutex<devices::Pairings>>,
    /// Server-link pairings that finished, by pairing id: the device row
    /// made for the other server.
    pub linked_devices: Arc<Mutex<HashMap<String, String>>>,
    /// Links to other servers waiting for their code.
    pub peer_joins: Arc<Mutex<peers::Joins>>,
    /// The name and the address linked servers reach this one at, when not
    /// the host name and `NAME.local:443` (tests).
    identity: Option<(String, String, u16)>,
    /// Devices' backup repositories.
    pub backups: Arc<restic::Backups>,
    /// The server's AI for paired devices.
    pub ai: Arc<ai::Ai>,
    /// The port devices connect to with their certificates.
    pub device_port: u16,
    /// Installed apps' HTTPS names.
    pub app_names: Arc<app_names::AppNames>,
    /// The root service's read-only queries.
    pub system: Arc<dyn system::SystemClient>,
    /// Live updates for the event stream.
    pub updates: tokio::sync::broadcast::Sender<dashboard::Update>,
    /// The newest system figures, sent first to a new event stream.
    pub latest_stats: Arc<Mutex<Option<enzimos_server_protocol::SystemStats>>>,
}

impl AppState {
    /// Opens the database in `config.state_dir` and, while the server has no
    /// accounts, writes a fresh setup code next to it.
    pub async fn open(config: &Config) -> Result<Self, Error> {
        Self::open_with(config, Hasher::production()).await
    }

    /// [`Self::open`] with a chosen password hasher; tests use a cheap one.
    pub async fn open_with(config: &Config, hasher: Hasher) -> Result<Self, Error> {
        prepare_private_dir(&config.state_dir)?;
        let store = Store::open(&config.state_dir.join("server.db"))?;
        let count = store.run(|conn| store::account_count(conn)).await?;
        // The setup code is the root service's; the console folder holds
        // the copy it shows, read when someone sets up.
        let paths: Vec<PathBuf> = config
            .console_dir
            .iter()
            .map(|dir| dir.join(SETUP_TOKEN_FILE))
            .collect();
        let configured = count > 0;
        let _ = std::fs::remove_file(config.state_dir.join(SETUP_TOKEN_FILE));
        Ok(Self {
            store,
            hasher,
            limiter: Arc::default(),
            access_limits: Arc::default(),
            oidc_flows: Arc::default(),
            selection_tickets: Arc::default(),
            pending: Arc::default(),
            setup_token: Arc::new(Mutex::new(None)),
            restoring: Arc::default(),
            configured: Arc::new(configured.into()),
            setup_token_paths: paths,
            clock: Clock::System,
            ui_dir: config.ui_dir.clone(),
            console_dir: config.console_dir.clone(),
            pki: None,
            cloud: None,
            trusted: None,
            certificates: None,
            sealer: Arc::new(seal::Sealer::open(&config.state_dir.join("share-key"))?),
            pairings: Arc::default(),
            linked_devices: Arc::default(),
            peer_joins: Arc::default(),
            identity: None,
            backups: Arc::new(restic::Backups::new(config.backup_dir.clone())),
            ai: Arc::new(ai::Ai::with_paths(
                config.ai_socket.clone(),
                config.ai_config.clone(),
                config.ai_models_dir.clone(),
            )),
            device_port: DEVICE_PORT,
            app_names: Arc::default(),
            system: Arc::new(system::BusSystem::default()),
            updates: tokio::sync::broadcast::channel(64).0,
            latest_stats: Arc::default(),
        })
    }

    /// An in-memory server with cheap hashing, a manual clock and the setup
    /// code `test-setup-code`.
    pub fn for_tests(ui_dir: Option<PathBuf>) -> (Self, Arc<AtomicI64>) {
        let time = Arc::new(AtomicI64::new(1_700_000_000));
        let state = Self {
            store: Store::in_memory().expect("in-memory database"),
            hasher: Hasher::for_tests(),
            limiter: Arc::default(),
            access_limits: Arc::default(),
            oidc_flows: Arc::default(),
            selection_tickets: Arc::default(),
            pending: Arc::default(),
            setup_token: Arc::new(Mutex::new(Some("test-setup-code".into()))),
            restoring: Arc::default(),
            configured: Arc::default(),
            setup_token_paths: Vec::new(),
            clock: Clock::Manual(time.clone()),
            ui_dir,
            console_dir: None,
            pki: None,
            cloud: None,
            trusted: None,
            certificates: None,
            sealer: Arc::new(seal::Sealer::for_tests()),
            pairings: Arc::default(),
            linked_devices: Arc::default(),
            peer_joins: Arc::default(),
            identity: None,
            backups: Arc::default(),
            ai: Arc::default(),
            device_port: DEVICE_PORT,
            app_names: Arc::default(),
            system: Arc::new(system::FixedSystem::default()),
            updates: tokio::sync::broadcast::channel(64).0,
            latest_stats: Arc::default(),
        };
        (state, time)
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// Answers system queries from `system` instead of the root service.
    pub fn with_system(mut self, system: Arc<dyn system::SystemClient>) -> Self {
        self.system = system;
        self
    }

    /// Keeps devices' backups under `dir`.
    pub fn with_backups(mut self, dir: PathBuf) -> Self {
        self.backups = Arc::new(restic::Backups::new(Some(dir)));
        self
    }

    /// Sends paired devices' AI requests to the inference service at `socket`.
    pub fn with_ai(mut self, socket: PathBuf) -> Self {
        self.ai = Arc::new(ai::Ai::new(Some(socket)));
        self
    }

    /// Configures custom AI socket, inference config, and model store paths (for tests).
    pub fn with_ai_paths(
        mut self,
        socket: Option<PathBuf>,
        config: Option<PathBuf>,
        models_dir: Option<PathBuf>,
    ) -> Self {
        self.ai = Arc::new(ai::Ai::with_paths(socket, config, models_dir));
        self
    }

    /// The most bytes the repository of device `id` may hold; 0 for no limit.
    pub async fn device_quota(&self, id: &str) -> Result<u64, Error> {
        let id = id.to_owned();
        let row = self.store.run(move |conn| store::device(conn, &id)).await?;
        Ok(row.map_or(0, |d| d.quota_bytes.max(0) as u64))
    }

    /// Devices connect to `port` with their certificates.
    pub fn with_device_port(mut self, port: u16) -> Self {
        self.device_port = port;
        self
    }

    /// Names this server `name`, reached by linked servers at `host:port`.
    pub fn with_identity(mut self, name: &str, host: &str, port: u16) -> Self {
        self.identity = Some((name.to_owned(), host.to_owned(), port));
        self
    }

    /// This server's name.
    pub fn name(&self) -> String {
        match &self.identity {
            Some((name, _, _)) => name.clone(),
            None => hostname(),
        }
    }

    /// Where linked servers reach this server.
    pub fn reach(&self) -> (String, u16) {
        match &self.identity {
            Some((_, host, port)) => (host.clone(), *port),
            None => (format!("{}.local", hostname()), 443),
        }
    }

    /// Serves this certificate authority at `/api/v1/tls`.
    pub fn with_certificates(mut self, certificates: Arc<serve::Certificates>) -> Self {
        self.certificates = Some(certificates);
        self
    }

    pub fn with_pki(mut self, pki: Arc<tls::Pki>) -> Self {
        self.pki = Some(pki);
        self
    }

    /// The setup code while the server has no administrator.
    pub(crate) fn current_setup_token(&self) -> Option<String> {
        let mut token = self.setup_token.lock().expect("setup token lock");
        if self.configured.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        if token.is_none() {
            *token = self
                .setup_token_paths
                .first()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty());
        }
        token.clone()
    }

    /// Whether the server has its first administrator.
    pub(crate) fn is_configured(&self) -> bool {
        self.configured.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Takes the one setup-or-restore slot, released when the guard drops,
    /// also when the request is cancelled.
    pub(crate) fn reserve_setup(&self) -> Option<SetupReservation> {
        (!self
            .restoring
            .swap(true, std::sync::atomic::Ordering::SeqCst))
        .then(|| SetupReservation(self.restoring.clone()))
    }

    /// Forgets the setup code once the first administrator exists.
    pub(crate) fn finish_setup(&self) {
        self.configured
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *self.setup_token.lock().expect("setup token lock") = None;
        for path in &self.setup_token_paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// See [`AppState::reserve_setup`].
pub(crate) struct SetupReservation(Arc<std::sync::atomic::AtomicBool>);

impl Drop for SetupReservation {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Once the server has an administrator, finishes a restore that was cut
/// off and has the root service end setup for good; retried until done.
pub fn spawn_setup_guard(state: AppState) {
    tokio::spawn(async move {
        loop {
            match config_backup::settle_setup(&state).await {
                Ok(()) => break,
                Err(e) => {
                    tracing::warn!(code = e.code, message = e.message, "setup not settled yet");
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                }
            }
        }
    });
}

fn prepare_private_dir(dir: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(dir)
        .map_err(|e| Error::internal(format_args!("{}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| Error::internal(format_args!("{}: {e}", dir.display())))?;
    }
    Ok(())
}

/// Writes `contents` to `path` with `mode`, replacing any earlier file.
pub fn write_file(path: &Path, contents: &str, mode: u32) -> Result<(), Error> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let _ = std::fs::remove_file(path);
    let mut file = options
        .open(path)
        .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))?;
    file.write_all(contents.as_bytes())
        .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))?;
    // The creation mode is narrowed by the umask (the service runs with
    // 0077), so set the intended mode explicitly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))?;
    }
    Ok(())
}

/// Builds the complete router: API routes first, then the web UI.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/tls", get(tls_info))
        .merge(auth::routes())
        .merge(dashboard::routes())
        .merge(storage::routes())
        .merge(accounts::routes())
        .merge(automation::routes())
        .merge(settings::routes())
        .merge(cloud::routes())
        .merge(trusted::routes())
        .merge(config_backup::routes())
        .merge(network::routes())
        .merge(vpn::routes())
        .merge(apps::routes())
        .merge(files::routes())
        .merge(alerts::routes())
        .merge(devices::routes())
        .merge(peers::routes())
        .merge(replication::routes())
        .merge(ai::routes())
        .merge(restic::routes())
        .merge(updates::routes())
        .merge(vms::routes())
        .fallback(api_not_found)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ));
    let ui_dir = state.ui_dir.clone();
    let proxy_state = state.clone();
    let mut app = Router::new().nest(API_PREFIX, api).with_state(state);
    if let Some(dir) = ui_dir {
        // Real files are served directly; only page addresses fall back to the
        // app shell so missing API or asset paths return 404.
        let index = SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        )
        .layer(ServeFile::new(dir.join("index.html")));
        let not_found = tower::service_fn(move |request: axum::extract::Request| {
            let index = index.clone();
            let serve_shell = matches!(
                *request.method(),
                axum::http::Method::GET | axum::http::Method::HEAD
            ) && is_page_route(request.uri().path());
            async move {
                if serve_shell {
                    let response = index.oneshot(request).await?;
                    Ok::<_, std::convert::Infallible>(response.into_response())
                } else {
                    Ok((
                        StatusCode::NOT_FOUND,
                        [(header::CACHE_CONTROL, "no-cache")],
                        "Not found",
                    )
                        .into_response())
                }
            }
        });
        let files = ServeDir::new(&dir)
            .precompressed_gzip()
            .fallback(not_found);
        let vary = SetResponseHeaderLayer::appending(
            header::VARY,
            HeaderValue::from_static("Accept-Encoding"),
        );
        let files = vary.layer(files);
        app = app.fallback_service(tower::service_fn(move |request: axum::extract::Request| {
            let hashed = hashed_asset(request.uri().path());
            let response = files.clone().oneshot(request);
            async move {
                let mut response = response.await?;
                let policy = if hashed
                    && matches!(
                        response.status(),
                        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
                    ) {
                    "public, max-age=31536000, immutable"
                } else {
                    "no-cache"
                };
                response
                    .headers_mut()
                    .entry(header::CACHE_CONTROL)
                    .or_insert(HeaderValue::from_static(policy));
                Ok::<_, std::convert::Infallible>(response)
            }
        }));
    }
    app.layer(SetResponseHeaderLayer::overriding(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ))
    .layer(SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
    .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
    // Responses that set a stricter policy (app icons) keep it.
    .layer(SetResponseHeaderLayer::if_not_present(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    ))
    // Outermost: requests for an app's own name go to the app, untouched by
    // the dashboard's headers.
    .layer(axum::middleware::from_fn_with_state(
        proxy_state,
        app_names::route,
    ))
}

fn is_page_route(path: &str) -> bool {
    if path == "/assets"
        || path.starts_with("/assets/")
        || path == "/api"
        || path.starts_with("/api/")
    {
        return false;
    }
    let trimmed = path.trim_end_matches('/');
    let last = trimmed.rsplit('/').next().unwrap_or_default();
    !last.contains('.')
}

// Vite emits /assets/<name>-<eight URL-safe hash characters>.<extension>.
// The hash itself may contain a hyphen.
fn hashed_asset(path: &str) -> bool {
    let Some((stem, ext)) = path
        .strip_prefix("/assets/")
        .and_then(|name| name.rsplit_once('.'))
    else {
        return false;
    };
    if stem.contains('/')
        || ext.is_empty()
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        || ext.eq_ignore_ascii_case("html")
        || ext.eq_ignore_ascii_case("htm")
    {
        return false;
    }
    let bytes = stem.as_bytes();
    bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// This machine's host name.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_owned())
        .unwrap_or_default()
}

async fn health(State(state): State<AppState>) -> Json<Health> {
    let setup_required = state.current_setup_token().is_some();
    Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        setup_required,
        hostname: hostname(),
    })
}

async fn tls_info(State(state): State<AppState>) -> Result<Json<TlsInfo>, Error> {
    let pki = state.pki.clone().ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "no-tls",
            "this server is not serving HTTPS",
        )
    })?;
    Ok(Json(TlsInfo {
        ca_fingerprint: pki.ca_fingerprint()?,
        ca_pem: pki.ca_pem()?,
        apps_ca_pem: pki.apps_ca_pem(time::OffsetDateTime::now_utc())?,
    }))
}

async fn api_not_found() -> Response {
    Error::new(StatusCode::NOT_FOUND, "not-found", "no such API route").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use enzimos_server_protocol::ApiError;
    use http_body_util::BodyExt;

    async fn get_path(app: Router, path: &str) -> (StatusCode, Vec<u8>) {
        let response = app
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        (
            status,
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
    }

    #[tokio::test]
    async fn health_answers_without_ui() {
        let (status, body) = get_path(router(AppState::for_tests(None).0), "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        let health: Health = serde_json::from_slice(&body).unwrap();
        assert_eq!(health.status, "ok");
    }

    #[tokio::test]
    async fn unknown_api_route_is_json_404() {
        let (status, body) = get_path(router(AppState::for_tests(None).0), "/api/v1/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let error: ApiError = serde_json::from_slice(&body).unwrap();
        assert_eq!(error.code, "not-found");
    }

    #[tokio::test]
    async fn static_assets_negotiate_only_installed_encodings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.js"), b"plain").unwrap();
        std::fs::write(dir.path().join("app.js.gz"), b"compressed").unwrap();
        let app = router(AppState::for_tests(Some(dir.path().into())).0);
        for (accept, gzip) in [("gzip", true), ("identity", false), ("gzip;q=0", false)] {
            let response = app
                .clone()
                .oneshot(
                    Request::get("/app.js")
                        .header(header::ACCEPT_ENCODING, accept)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
            assert_eq!(
                response.headers().contains_key(header::CONTENT_ENCODING),
                gzip
            );
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, if gzip { "compressed" } else { "plain" });
        }
    }

    #[tokio::test]
    async fn only_hashed_build_assets_are_immutable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        for file in [
            "index.html",
            "assets/ui-C-5q4AVE.js",
            "assets/plain.js",
            "assets/doc-12345678.html",
            "app-12345678.js",
        ] {
            std::fs::write(dir.path().join(file), b"ui").unwrap();
        }
        let app = router(AppState::for_tests(Some(dir.path().into())).0);
        for (path, expected) in [
            (
                "/assets/ui-C-5q4AVE.js",
                "public, max-age=31536000, immutable",
            ),
            ("/", "no-cache"),
            ("/index.html", "no-cache"),
            ("/storage/pools", "no-cache"),
            ("/assets/plain.js", "no-cache"),
            ("/assets/doc-12345678.html", "no-cache"),
            ("/app-12345678.js", "no-cache"),
            ("/api/v1/health", "no-store"),
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                expected,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn client_routes_fall_back_to_index() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<!DOCTYPE html>ui").unwrap();
        let app = router(AppState::for_tests(Some(dir.path().into())).0);
        let (status, body) = get_path(app.clone(), "/pools").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"<!DOCTYPE html>ui");
        let (status, _) = get_path(app.clone(), "/assets/missing-12345678.js").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = get_path(app.clone(), "/missing.png").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = get_path(app, "/api/v1/does-not-exist").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
