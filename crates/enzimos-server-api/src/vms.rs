//! Virtual machines: their pages' data, the ISO library, the console relay
//! and the Overview's list of apps and VMs. Changes go through the
//! operations in `storage.rs` (`vm-create`, ...); see `docs/vms.md`.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{
    AppsOverview, ConsoleTicket, IsoDownloadRequest, IsoImage, IsoLibrary, IsoTransfer, Operation,
    Role, VmConfig, VmDetails, VmHost, VmOs, VmStats, VmsOverview, Workload, Workloads,
};
use enzimos_server_vms::layout::{LIBRARY_MARKER, LIBRARY_PATH};
use enzimos_server_vms::names::{disk_format, valid_iso_name, valid_vm_name};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest, unix::AsyncFd};
use tokio_stream::StreamExt;

use crate::AppState;
use crate::auth::{Admin, Client, SignedIn, audit, lease::Lease};
use crate::error::{Error, Result};
use crate::random;
use crate::system::Call;

/// GPU option ROMs: real ones are 64 KiB to 1 MiB.
const ROM_MIN: usize = 2 * 1024;
const ROM_MAX: usize = 4 * 1024 * 1024;
const TICKET_LIFETIME: Duration = Duration::from_secs(30);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/vms", get(overview))
        .route("/vms/host", get(host))
        .route("/vms/presets", get(presets))
        .route("/vms/library", get(library))
        .route("/vms/seed", post(seed))
        .route("/vms/library/downloads", post(download))
        .route(
            "/vms/library/vbios/{file}",
            put(upload_rom)
                .delete(remove_rom)
                .layer(DefaultBodyLimit::max(ROM_MAX + 1)),
        )
        .route(
            "/vms/library/{file}",
            put(upload_iso).layer(DefaultBodyLimit::disable()),
        )
        .route("/vms/library/{file}", delete(remove_iso))
        .route("/vms/{name}", get(details))
        .route("/vms/{name}/stats", get(stats))
        .route("/vms/{name}/logs", get(logs))
        .route("/vms/{name}/power", post(power))
        .route("/vms/{name}/usb/attach", post(usb_attach))
        .route("/vms/{name}/usb/detach", post(usb_detach))
        .route("/vms/{name}/console", post(console_ticket))
        .route("/vms/{name}/console/ws", get(console_socket))
        .route("/vms/{name}/screenshot", get(screenshot))
        .route("/workloads", get(workloads))
}

fn name_ok(name: &str) -> Result<()> {
    if valid_vm_name(name) {
        Ok(())
    } else {
        Err(Error::bad_request("request-invalid", "not a VM name"))
    }
}

async fn query<T: serde::de::DeserializeOwned>(
    state: &AppState,
    name: &str,
    params: Value,
) -> Result<T> {
    let answer = state
        .system
        .call(Call::Query {
            name: name.into(),
            params,
        })
        .await?;
    serde_json::from_value(answer).map_err(Error::internal)
}

async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<VmsOverview>> {
    Ok(Json(query(&state, "vms", json!({"watch":true})).await?))
}

async fn host(State(state): State<AppState>, _admin: Admin) -> Result<Json<VmHost>> {
    Ok(Json(query(&state, "vm-host", json!({})).await?))
}

async fn details(
    State(state): State<AppState>,
    _admin: Admin,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<VmDetails>> {
    name_ok(&name)?;
    Ok(Json(query(&state, "vm", json!({ "name": name })).await?))
}

#[derive(Deserialize)]
struct StatsRange {
    #[serde(alias = "window")]
    range: Option<String>,
}

pub async fn record_metrics(state: &AppState, overview: &VmsOverview) -> Result<()> {
    let names: Vec<_> = overview
        .vms
        .iter()
        .filter(|vm| vm.cpu_percent.is_some())
        .map(|vm| vm.name.clone())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let mut latest: HashMap<String, Value> =
        query(state, "vm-stats", json!({"latest":true})).await?;
    let now = state.now();
    state
        .store
        .run(move |db| {
            for name in names {
                let Some(Value::Object(mut sample)) = latest.remove(&name) else {
                    continue;
                };
                let Some(at) = sample.remove("at").and_then(|v| v.as_i64()) else {
                    continue;
                };
                if now - at > 15 {
                    continue;
                }
                let values = sample
                    .into_iter()
                    .filter_map(|(k, v)| Some((k, v.as_f64()?)))
                    .collect();
                crate::history::record(db, &format!("vm:{name}"), at, values)?;
            }
            Ok(())
        })
        .await
}

async fn stats(
    State(state): State<AppState>,
    _admin: Admin,
    UrlPath(name): UrlPath<String>,
    Query(q): Query<StatsRange>,
) -> Result<Json<Value>> {
    name_ok(&name)?;
    if let Some(range) = q.range {
        if !matches!(range.as_str(), "1h" | "24h" | "7d") {
            return Err(Error::bad_request(
                "request-invalid",
                "Unknown VM history range.",
            ));
        }
        let now = state.now();
        return state
            .store
            .run(move |db| crate::history::read(db, &format!("vm:{name}"), now, &range))
            .await
            .map(Json);
    }
    let live: VmStats = query(&state, "vm-stats", json!({ "name": name })).await?;
    Ok(Json(json!(live)))
}

#[derive(Deserialize)]
struct Lines {
    lines: Option<u32>,
}

async fn logs(
    State(state): State<AppState>,
    _admin: Admin,
    UrlPath(name): UrlPath<String>,
    Query(q): Query<Lines>,
) -> Result<Json<Value>> {
    name_ok(&name)?;
    Ok(Json(
        query(
            &state,
            "vm-logs",
            json!({ "name": name, "lines": q.lines.unwrap_or(300) }),
        )
        .await?,
    ))
}

#[derive(Deserialize)]
struct PresetQuery {
    os: VmOs,
    #[serde(default)]
    name: String,
    #[serde(default)]
    pool: String,
    #[serde(default)]
    iso: String,
}

/// A starting configuration; the form changes what it needs.
async fn presets(_admin: Admin, Query(q): Query<PresetQuery>) -> Result<Json<VmConfig>> {
    let library = list_library(&library_dir());
    let names: Vec<String> = library
        .images
        .iter()
        .map(|i| i.name.clone())
        .chain(library.transfers.iter().map(|t| t.name.clone()))
        .collect();
    Ok(Json(enzimos_server_vms::presets::preset(
        q.os, &q.name, &q.pool, &q.iso, &names,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveUsbRequest {
    vendor_id: String,
    product_id: String,
    #[serde(default)]
    serial: String,
    #[serde(default)]
    port: String,
}

async fn run_live_usb(
    state: &AppState,
    signed_in: &SignedIn,
    client: String,
    name: String,
    op_name: &'static str,
    req: LiveUsbRequest,
) -> Result<Json<Operation>> {
    name_ok(&name)?;
    let id: String = random::bytes::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let actor = signed_in.account.name.clone();
    let params = json!({
        "name": name,
        "vendorId": req.vendor_id,
        "productId": req.product_id,
        "serial": req.serial,
        "port": req.port,
    });
    let outcome = async {
        let plan = state
            .system
            .call(Call::Plan {
                id: id.clone(),
                operation: op_name.into(),
                params,
                actor: actor.clone(),
            })
            .await?;
        let digest = plan["planSha256"].as_str().unwrap_or_default().to_owned();
        state
            .system
            .call(Call::Submit {
                id,
                plan_sha256: digest,
            })
            .await
    }
    .await;
    audit(
        state,
        Some(actor),
        op_name,
        client,
        if outcome.is_ok() { "submitted" } else { "failed" },
    )
    .await;
    Ok(Json(serde_json::from_value(outcome?).map_err(Error::internal)?))
}

async fn usb_attach(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(name): UrlPath<String>,
    Json(req): Json<LiveUsbRequest>,
) -> Result<Json<Operation>> {
    run_live_usb(&state, &signed_in, client, name, "vm-usb-attach", req).await
}

async fn usb_detach(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(name): UrlPath<String>,
    Json(req): Json<LiveUsbRequest>,
) -> Result<Json<Operation>> {
    run_live_usb(&state, &signed_in, client, name, "vm-usb-detach", req).await
}

#[derive(Deserialize)]
struct PowerRequest {
    action: String,
}

/// Plans and submits `vm-power` in one step: power actions are reviewed in
/// the dashboard's own confirmation, not as a plan.
async fn power(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(name): UrlPath<String>,
    Json(req): Json<PowerRequest>,
) -> Result<Json<Operation>> {
    name_ok(&name)?;
    let id: String = random::bytes::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let actor = signed_in.account.name.clone();
    let outcome = async {
        let plan = state
            .system
            .call(Call::Plan {
                id: id.clone(),
                operation: "vm-power".into(),
                params: json!({ "name": name, "action": req.action }),
                actor: actor.clone(),
            })
            .await?;
        let digest = plan["planSha256"].as_str().unwrap_or_default().to_owned();
        state
            .system
            .call(Call::Submit {
                id,
                plan_sha256: digest,
            })
            .await
    }
    .await;
    audit(
        &state,
        Some(actor),
        "vm-power",
        client,
        if outcome.is_ok() {
            "submitted"
        } else {
            "refused"
        },
    )
    .await;
    Ok(Json(
        serde_json::from_value(outcome?).map_err(Error::internal)?,
    ))
}

// ---------------------------------------------------------------- console

struct Ticket {
    vm: String,
    session: [u8; 32],
    expires: Instant,
}

static TICKETS: LazyLock<Mutex<HashMap<String, Ticket>>> = LazyLock::new(Mutex::default);

/// A single-use ticket for the console's WebSocket. The WebSocket request
/// carries no CSRF header, so the ticket, issued to this session over a
/// CSRF-checked request, is what proves the page asked for it.
async fn console_ticket(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<ConsoleTicket>> {
    name_ok(&name)?;
    let ticket = random::token();
    {
        let mut tickets = TICKETS.lock().expect("tickets");
        let now = Instant::now();
        tickets.retain(|_, t| t.expires > now);
        tickets.insert(
            ticket.clone(),
            Ticket {
                vm: name,
                session: signed_in.token_hash,
                expires: now + TICKET_LIFETIME,
            },
        );
    }
    audit(
        &state,
        Some(signed_in.account.name),
        "vm-console",
        client,
        "ok",
    )
    .await;
    Ok(Json(ConsoleTicket { ticket }))
}

/// Takes a ticket: it must be this session's, for this VM, and fresh.
fn redeem(ticket: &str, vm: &str, session: &[u8; 32]) -> bool {
    let Some(t) = TICKETS.lock().expect("tickets").remove(ticket) else {
        return false;
    };
    t.vm == vm && &t.session == session && t.expires > Instant::now()
}

/// The browser sends `Origin` with every WebSocket; another site's page,
/// or this one over plain HTTP, must not reach the console with the
/// administrator's cookie. Only `https://` and this very host are accepted.
fn same_origin(headers: &HeaderMap) -> bool {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    match (origin, host) {
        (Some(origin), Some(host)) => origin.strip_prefix("https://") == Some(host),
        _ => false,
    }
}

/// Whether a console's session may still use it: it exists, has not timed
/// out, and its account is still an enabled administrator.
async fn session_allows_console(state: &AppState, token_hash: [u8; 32]) -> bool {
    let now = state.now();
    state
        .store
        .run(move |conn| {
            let ok = crate::store::session(conn, &token_hash)?.is_some_and(|row| {
                row.account.role == Role::Admin
                    && !row.account.disabled
                    && row.last_seen >= now - crate::auth::IDLE_SECONDS
                    && row.created_at >= now - crate::auth::ABSOLUTE_SECONDS
            });
            if ok {
                // Using the console is activity.
                crate::store::touch_session(conn, &token_hash, now)?;
            }
            Ok(ok)
        })
        .await
        .unwrap_or(false)
}

#[derive(Deserialize)]
struct TicketQuery {
    #[serde(default)]
    serial: bool,
    ticket: String,
}

static BUS: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();

async fn console_proxy() -> Result<enzimos_server_system::vms::console::ServerVmsProxy<'static>> {
    let connection = BUS
        .get_or_try_init(zbus::Connection::system)
        .await
        .map_err(|e| Error::internal(format_args!("system bus: {e}")))?;
    enzimos_server_system::vms::console::ServerVmsProxy::new(connection)
        .await
        .map_err(|e| Error::internal(format_args!("system service: {e}")))
}

fn console_result<T>(result: zbus::Result<T>) -> Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(zbus::Error::MethodError(n, Some(message), _)) if n.as_str().ends_with(".Refused") => {
            Err(crate::system::refusal(&message))
        }
        Err(e) => Err(Error::internal(format_args!("console: {e}"))),
    }
}

async fn screenshot(_admin: Admin, UrlPath(name): UrlPath<String>) -> Result<Response> {
    name_ok(&name)?;
    let png = console_result(console_proxy().await?.screenshot(&name).await)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        png,
    )
        .into_response())
}

async fn console_socket(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    UrlPath(name): UrlPath<String>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response> {
    name_ok(&name)?;
    if !same_origin(&headers) {
        return Err(Error::forbidden("cross-origin request refused"));
    }
    if !redeem(&q.ticket, &name, &signed_in.token_hash) {
        return Err(Error::forbidden("the console ticket is not valid"));
    }
    let proxy = console_proxy().await?;
    let (fd, upgrade) = if q.serial {
        (
            console_result(proxy.open_serial(&name).await)?,
            upgrade.max_frame_size(65536).max_message_size(65536),
        )
    } else {
        (console_result(proxy.open_console(&name).await)?, upgrade)
    };
    let fd: std::os::fd::OwnedFd = fd.into();
    let file = std::fs::File::from(fd);
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    fcntl(&file, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(Error::internal)?;
    // SAFETY: File owns the descriptor and relay only borrows it through shared references.
    #[allow(unsafe_code)]
    let stream = unsafe { AsyncFd::register(file) }.map_err(Error::internal)?;
    let token_hash = signed_in.token_hash;
    Ok(upgrade
        .protocols(["binary"])
        .on_upgrade(move |socket| relay(socket, stream, state, token_hash))
        .into_response())
}

/// How often an open console checks that its session may still use it.
const CONSOLE_RECHECK: Duration = Duration::from_secs(5);

async fn write_console(stream: &AsyncFd<std::fs::File>, mut bytes: &[u8]) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let n = stream
            .async_io(Interest::WRITABLE, |mut file| file.write(bytes))
            .await?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[n..];
    }
    Ok(())
}

/// Copies the console stream both ways until either side closes, or the
/// session is signed out, expires or loses administrator rights.
async fn relay(
    mut socket: WebSocket,
    stream: AsyncFd<std::fs::File>,
    state: AppState,
    token_hash: [u8; 32],
) {
    use std::io::Read;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut recheck = tokio::time::interval(CONSOLE_RECHECK);
    recheck.tick().await;
    loop {
        tokio::select! {
            _ = recheck.tick() => {
                if !session_allows_console(&state, token_hash).await {
                    tracing::info!("closing a console whose session ended");
                    break;
                }
            }
            read = stream.async_io(Interest::READABLE, |mut file| file.read(&mut buffer)) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let send = socket.send(Message::Binary(buffer[..n].to_vec().into()));
                    if !matches!(tokio::time::timeout(CONSOLE_RECHECK, send).await, Ok(Ok(()))) {
                        break;
                    }
                }
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(data))) => {
                    let write = write_console(&stream, &data);
                    if !matches!(tokio::time::timeout(CONSOLE_RECHECK, write).await, Ok(Ok(()))) {
                        break;
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_))) => {}
                _ => break,
            },
        }
    }
    let _ = tokio::time::timeout(CONSOLE_RECHECK, socket.send(Message::Close(None))).await;
}

// ---------------------------------------------------------------- library

pub fn library_dir() -> PathBuf {
    PathBuf::from(LIBRARY_PATH)
}

/// The largest image the library takes, and how long a transfer may run.
pub const MAX_IMAGE: u64 = enzimos_server_vms::layout::MAX_IMAGE_BYTES;
const MAX_TRANSFER_SECONDS: u64 = 6 * 3600;
/// Transfers at the same time.
const MAX_TRANSFERS: usize = 2;
/// Room always left free on the library's pool, for the VMs and apps on it.
pub const SPACE_MARGIN: u64 = 2 << 30;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    added_at: i64,
    #[serde(default)]
    source: String,
    /// The transfer the file came from; a VM's drive given the image while
    /// it arrived is bound to it.
    #[serde(default)]
    transfer: String,
}

/// A transfer in progress and the space it holds.
struct Transfer {
    info: IsoTransfer,
    reserved: u64,
    at: Instant,
}

static TRANSFERS: LazyLock<Mutex<Vec<Transfer>>> = LazyLock::new(Mutex::default);

fn transfers() -> Vec<IsoTransfer> {
    let mut all = TRANSFERS.lock().expect("transfers");
    // Failed transfers stay listed for an hour.
    all.retain(|t| t.info.state != "failed" || t.at.elapsed() < Duration::from_secs(3600));
    all.iter().map(|t| t.info.clone()).collect()
}

fn set_transfer(name: &str, change: impl FnOnce(&mut IsoTransfer)) {
    if let Some(t) = TRANSFERS
        .lock()
        .expect("transfers")
        .iter_mut()
        .find(|t| t.info.name == name)
    {
        change(&mut t.info);
        t.at = Instant::now();
    }
}

fn fail_transfer(name: &str, error: String) {
    if let Some(t) = TRANSFERS
        .lock()
        .expect("transfers")
        .iter_mut()
        .find(|t| t.info.name == name)
    {
        t.info.state = "failed".into();
        t.info.error = error;
        t.reserved = 0;
        t.at = Instant::now();
    }
}

fn end_transfer(name: &str) {
    TRANSFERS
        .lock()
        .expect("transfers")
        .retain(|t| t.info.name != name);
}

/// Starts tracking a transfer and reserves its space: the known size, or as
/// much as the pool can spare up to [`MAX_IMAGE`]. Refused for a name
/// already arriving, with too many transfers running, or without room.
/// Returns the transfer id and the most bytes it may write.
fn begin_transfer(
    name: &str,
    source: &str,
    total: Option<u64>,
    expected: &str,
    free: u64,
) -> Result<(String, u64)> {
    let mut all = TRANSFERS.lock().expect("transfers");
    if all
        .iter()
        .any(|t| t.info.name == name && t.info.state != "failed")
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "iso-exists",
            format!("{name} is already arriving"),
        ));
    }
    if all.iter().filter(|t| t.info.state != "failed").count() >= MAX_TRANSFERS {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "too-many-transfers",
            "wait for an image to finish arriving",
        ));
    }
    let held: u64 = all.iter().map(|t| t.reserved).sum();
    let budget = free
        .saturating_sub(held)
        .saturating_sub(SPACE_MARGIN)
        .min(MAX_IMAGE);
    let limit = match total {
        Some(t) if t > budget => {
            return Err(Error::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "no-space",
                "the library's pool does not have room for this image",
            ));
        }
        Some(t) => t,
        None => budget,
    };
    if limit == 0 {
        return Err(Error::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "no-space",
            "the library's pool is full",
        ));
    }
    all.retain(|t| t.info.name != name);
    let id = random::token();
    all.push(Transfer {
        info: IsoTransfer {
            name: name.into(),
            source: source.into(),
            received_bytes: 0,
            total_bytes: total,
            state: "running".into(),
            error: String::new(),
            expected_sha256: expected.into(),
        },
        reserved: limit,
        at: Instant::now(),
    });
    Ok((id, limit))
}

/// Removes a partial file and its transfer unless the transfer finished,
/// also when the request carrying it is dropped half way.
struct Partial {
    path: PathBuf,
    name: String,
    done: bool,
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
            end_transfer(&self.name);
        }
    }
}

fn read_meta(dir: &Path, key: &str) -> Meta {
    std::fs::read(dir.join(".meta").join(format!("{key}.json")))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_meta(dir: &Path, key: &str, meta: &Meta) -> std::io::Result<()> {
    let path = dir.join(".meta").join(format!("{key}.json"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_vec(meta).expect("meta"))
}

fn images_in(dir: &Path, folder: &Path, ext: &str) -> Vec<IsoImage> {
    let mut out: Vec<IsoImage> = std::fs::read_dir(folder)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    if name.starts_with('.')
                        || !(name.to_ascii_lowercase().ends_with(ext)
                            || (ext == ".iso" && disk_format(&name).is_some()))
                    {
                        return None;
                    }
                    let meta = e.metadata().ok()?;
                    let key = if folder == dir {
                        name.clone()
                    } else {
                        format!("vbios/{name}")
                    };
                    let m = read_meta(dir, &key);
                    Some(IsoImage {
                        name,
                        size_bytes: meta.len(),
                        sha256: m.sha256,
                        added_at: m.added_at,
                        source: m.source,
                        used_by: Vec::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

fn free_bytes(dir: &Path) -> u64 {
    nix::sys::statvfs::statvfs(dir)
        .map(|s| s.blocks_available() * s.fragment_size())
        .unwrap_or(0)
}

/// The library as stored in `dir`, without who uses what.
pub fn list_library(dir: &Path) -> IsoLibrary {
    let dataset = std::fs::read_to_string(dir.join(LIBRARY_MARKER))
        .ok()
        .map(|s| s.trim().to_owned());
    IsoLibrary {
        free_bytes: if dataset.is_some() {
            free_bytes(dir)
        } else {
            0
        },
        images: images_in(dir, dir, ".iso"),
        roms: images_in(dir, &dir.join("vbios"), ".rom"),
        transfers: transfers(),
        dataset,
    }
}

async fn library(State(state): State<AppState>, _admin: Admin) -> Result<Json<IsoLibrary>> {
    let mut lib = tokio::task::spawn_blocking(|| list_library(&library_dir()))
        .await
        .map_err(Error::internal)?;
    if let Ok(media) = query::<Value>(&state, "vm-media", json!({})).await {
        let users = |kind: &str, name: &str| -> Vec<String> {
            media[kind][name]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        };
        for i in &mut lib.images {
            i.used_by = users("isos", &i.name);
        }
        for r in &mut lib.roms {
            r.used_by = users("roms", &r.name);
        }
    }
    Ok(Json(lib))
}

fn require_library(dir: &Path) -> Result<()> {
    if dir.join(LIBRARY_MARKER).exists() {
        Ok(())
    } else {
        Err(Error::new(
            StatusCode::CONFLICT,
            "library-not-set-up",
            "set up the ISO library on a pool first",
        ))
    }
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Puts a finished file in place with its metadata. Never replaces a file
/// that appeared under the name meanwhile: a hard link fails if it exists.
fn finish_file(dir: &Path, partial: &Path, key: &str, meta: &Meta) -> std::io::Result<()> {
    let target = dir.join(key);
    std::fs::set_permissions(partial, std::fs::Permissions::from_mode(0o644))?;
    std::fs::File::open(partial)?.sync_all()?;
    std::fs::hard_link(partial, &target)?;
    std::fs::remove_file(partial)?;
    write_meta(dir, key, meta)
}

fn image(dir: &Path, key: &str) -> IsoImage {
    let m = read_meta(dir, key);
    IsoImage {
        name: key.trim_start_matches("vbios/").into(),
        size_bytes: std::fs::metadata(dir.join(key))
            .map(|m| m.len())
            .unwrap_or(0),
        sha256: m.sha256,
        added_at: m.added_at,
        source: m.source,
        used_by: Vec::new(),
    }
}

/// Creates a transfer's partial file and its metadata stub, which names the
/// transfer, so a drive given the image now is bound to this transfer.
fn open_partial(dir: &Path, name: &str, transfer: &str) -> Result<(Partial, std::fs::File)> {
    let path = dir.join(".transfers").join(format!("{name}.partial"));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| Error::new(StatusCode::CONFLICT, "iso-exists", e.to_string()))?;
    let guard = Partial {
        path,
        name: name.to_owned(),
        done: false,
    };
    write_meta(
        dir,
        name,
        &Meta {
            transfer: transfer.to_owned(),
            ..Meta::default()
        },
    )
    .map_err(Error::internal)?;
    Ok((guard, file))
}

fn cloud_user(user: &str, key: &str) -> Result<String> {
    let bad = || {
        Error::bad_request(
            "request-invalid",
            "Use a Linux user name and an Ed25519 public key.",
        )
    };
    if user.is_empty()
        || user.len() > 32
        || !user.as_bytes()[0].is_ascii_lowercase()
        || !user
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(bad());
    }
    let mut parts = key.split_whitespace();
    if parts.next() != Some("ssh-ed25519") {
        return Err(bad());
    }
    let data = parts.next().ok_or_else(bad)?;
    let bytes = data_encoding::BASE64
        .decode(data.as_bytes())
        .map_err(|_| bad())?;
    if bytes.len() != 51 || !bytes.starts_with(b"\0\0\0\x0bssh-ed25519\0\0\0\x20") {
        return Err(bad());
    }
    Ok(format!(
        "#cloud-config\nssh_pwauth: false\nusers:\n  - name: '{user}'\n    lock_passwd: true\n    sudo: 'ALL=(ALL) NOPASSWD:ALL'\n    ssh_authorized_keys:\n      - ssh-ed25519 {data}\n"
    ))
}
fn make_seed(dir: &Path, user_data: String) -> std::io::Result<(String, Vec<u8>)> {
    let temp = tempfile::tempdir_in(dir.join(".transfers"))?;
    let id = hex(&random::bytes::<16>());
    let name = format!("seed-{id}.iso");
    std::fs::write(temp.path().join("user-data"), user_data)?;
    std::fs::write(
        temp.path().join("meta-data"),
        format!("instance-id: {id}\n"),
    )?;
    let result = std::process::Command::new("xorriso")
        .current_dir(temp.path())
        .args([
            "-as",
            "mkisofs",
            "-V",
            "cidata",
            "-J",
            "-r",
            "-o",
            "seed.iso",
            "user-data",
            "meta-data",
        ])
        .output()?;
    if !result.status.success() {
        return Err(std::io::Error::other("Could not build cloud-init media"));
    }
    let path = temp.path().join("seed.iso");
    Ok((name, std::fs::read(path)?))
}
async fn seed(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(v): Json<Value>,
) -> Result<Json<IsoImage>> {
    let dir = library_dir();
    require_library(&dir)?;
    let data = cloud_user(
        v["user"].as_str().unwrap_or_default(),
        v["key"].as_str().unwrap_or_default(),
    )?;
    let now = state.now();
    let folder = dir.clone();
    let (name, bytes) = tokio::task::spawn_blocking(move || make_seed(&folder, data))
        .await
        .map_err(Error::internal)?
        .map_err(Error::internal)?;
    let sha256 = hex(&Sha256::digest(&bytes));
    state
        .system
        .call(Call::PublishSeed(
            name.clone(),
            crate::system::SeedBytes(bytes),
        ))
        .await?;
    if let Err(e) = write_meta(
        &dir,
        &name,
        &Meta {
            sha256,
            added_at: now,
            source: String::new(),
            transfer: random::token(),
        },
    ) {
        let _ = std::fs::remove_file(dir.join(&name));
        return Err(Error::internal(e));
    }
    let iso = image(&dir, &name);
    audit(&state, Some(admin.account.name), "vm-seed", client, "ok").await;
    Ok(Json(iso))
}

#[cfg(test)]
mod seed_tests {
    use super::*;
    #[test]
    fn seed_validation() {
        assert!(cloud_user("bad\nuser", "ssh-ed25519 foo").is_err());
        assert!(cloud_user("user", "ssh-ed25519 foo").is_err());
        let mut bytes = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
        bytes.extend([42; 32]);
        let data = cloud_user(
            "user",
            &format!(
                "ssh-ed25519 {} comment\nunsafe",
                data_encoding::BASE64.encode(&bytes)
            ),
        )
        .unwrap();
        assert!(!data.contains("unsafe"));
    }
    #[test]
    #[ignore = "requires xorriso in guest"]
    fn guest_seed() {
        let t = tempfile::tempdir().unwrap();
        for name in [".transfers", ".meta"] {
            std::fs::create_dir(t.path().join(name)).unwrap();
        }
        let (name, bytes) = make_seed(t.path(), "#cloud-config\n".into()).unwrap();
        assert!(!t.path().join(name).exists());
        assert_eq!(
            std::fs::read_dir(t.path().join(".transfers"))
                .unwrap()
                .count(),
            0
        );
        for s in ["cidata", "instance-id:", "#cloud-config"] {
            assert!(bytes.windows(s.len()).any(|w| w == s.as_bytes()));
        }
    }
}

/// `PUT /vms/library/{file}.iso`: streams the body to the library,
/// hashing it on the way, within the space reserved for it.
async fn upload_iso(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(file): UrlPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<IsoImage>> {
    if !valid_iso_name(&file) && disk_format(&file).is_none() {
        return Err(Error::bad_request(
            "request-invalid",
            "Use an ISO, QCOW2, VMDK, VHDX, raw or img filename.",
        ));
    }
    let dir = library_dir();
    require_library(&dir)?;
    if dir.join(&file).exists() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "iso-exists",
            format!("{file} is already in the library"),
        ));
    }
    let total = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let (transfer, limit) = begin_transfer(&file, "upload", total, "", free_bytes(&dir))?;
    let (mut partial, handle) = match open_partial(&dir, &file, &transfer) {
        Ok(p) => p,
        Err(e) => {
            end_transfer(&file);
            return Err(e);
        }
    };
    let lease = Lease::new(&state, &signed_in);
    let body = Body::from_stream(lease.clone().stream(body.into_data_stream()));
    let received = receive(body, tokio::fs::File::from_std(handle), &file, limit).await;
    let result = lease.check().await.and(received);
    let outcome = match result {
        Ok(sha256) => {
            let (d, p, f) = (dir.clone(), partial.path.clone(), file.clone());
            let meta = Meta {
                sha256,
                added_at: state.now(),
                source: String::new(),
                transfer,
            };
            tokio::task::spawn_blocking(move || finish_file(&d, &p, &f, &meta))
                .await
                .map_err(Error::internal)?
                .map_err(|e| Error::new(StatusCode::CONFLICT, "iso-exists", e.to_string()))
        }
        Err(e) => Err(e),
    };
    if outcome.is_ok() {
        partial.done = true;
        end_transfer(&file);
    }
    audit(
        &state,
        Some(signed_in.account.name),
        "vm-iso-upload",
        client,
        if outcome.is_ok() { "ok" } else { "failed" },
    )
    .await;
    outcome?;
    Ok(Json(image(&dir, &file)))
}

/// Writes the body, refusing more than `limit` bytes whatever the request
/// said its length was.
async fn receive(body: Body, mut file: tokio::fs::File, name: &str, limit: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::bad_request("upload-interrupted", e.to_string()))?;
        received += chunk.len() as u64;
        if received > limit {
            return Err(Error::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "no-space",
                "the image is larger than the room reserved for it",
            ));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| Error::new(StatusCode::INSUFFICIENT_STORAGE, "no-space", e.to_string()))?;
        hasher.update(&chunk);
        set_transfer(name, |t| t.received_bytes = received);
    }
    file.flush().await.map_err(Error::internal)?;
    if received == 0 {
        return Err(Error::bad_request("request-invalid", "the image is empty"));
    }
    Ok(hex(&hasher.finalize()))
}

/// Checks that a file looks like a PCI option ROM.
pub fn check_rom(bytes: &[u8]) -> std::result::Result<(), &'static str> {
    if bytes.len() < ROM_MIN || bytes.len() > ROM_MAX {
        return Err("a GPU ROM is 2 KiB to 4 MiB");
    }
    if bytes[0..2] != [0x55, 0xaa] {
        return Err(
            "this is not a PCI option ROM (it does not start with 55 AA); a ROM saved with GPU-Z or nvflash may have a header to remove first",
        );
    }
    Ok(())
}

async fn upload_rom(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(file): UrlPath<String>,
    body: Body,
) -> Result<Json<IsoImage>> {
    let stem_ok = file.to_ascii_lowercase().ends_with(".rom")
        && valid_iso_name(&format!(
            "{}.iso",
            file.trim_end_matches(".rom").trim_end_matches(".ROM")
        ));
    if !stem_ok {
        return Err(Error::bad_request(
            "request-invalid",
            "ROM names end in .rom and use letters, digits, ., -, _ and +",
        ));
    }
    let dir = library_dir();
    require_library(&dir)?;
    let key = format!("vbios/{file}");
    if dir.join(&key).exists() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "iso-exists",
            format!("{file} is already in the library"),
        ));
    }
    let lease = Lease::new(&state, &signed_in);
    let body = Body::from_stream(lease.clone().stream(body.into_data_stream()));
    let received = axum::body::to_bytes(body, ROM_MAX + 1).await;
    lease.check().await?;
    let bytes =
        received.map_err(|_| Error::bad_request("rom-invalid", "a GPU ROM is 2 KiB to 4 MiB"))?;
    check_rom(&bytes).map_err(|why| Error::bad_request("rom-invalid", why))?;
    let meta = Meta {
        sha256: hex(&Sha256::digest(&bytes)),
        added_at: state.now(),
        source: String::new(),
        transfer: random::token(),
    };
    let (d, k) = (dir.clone(), key.clone());
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(d.join("vbios"))?;
        let partial = d
            .join(".transfers")
            .join(format!("{}.rom.partial", k.trim_start_matches("vbios/")));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)?;
        f.write_all(&bytes)?;
        let done = finish_file(&d, &partial, &k, &meta);
        let _ = std::fs::remove_file(&partial);
        done
    })
    .await
    .map_err(Error::internal)?
    .map_err(|e| Error::new(StatusCode::CONFLICT, "iso-exists", e.to_string()))?;
    audit(
        &state,
        Some(signed_in.account.name),
        "vm-rom-upload",
        client,
        "ok",
    )
    .await;
    Ok(Json(image(&dir, &key)))
}

/// Removes a library file through the root service's operation queue, so
/// it cannot race a VM being given it.
async fn remove(
    state: &AppState,
    actor: String,
    client: String,
    kind: &str,
    name: String,
) -> Result<StatusCode> {
    require_library(&library_dir())?;
    let id: String = random::bytes::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let outcome = async {
        let plan = state
            .system
            .call(Call::Plan {
                id: id.clone(),
                operation: "vm-media-delete".into(),
                params: json!({ "name": name, "kind": kind }),
                actor: actor.clone(),
            })
            .await?;
        let digest = plan["planSha256"].as_str().unwrap_or_default().to_owned();
        let mut record = state
            .system
            .call(Call::Submit {
                id: id.clone(),
                plan_sha256: digest,
            })
            .await?;
        for _ in 0..50 {
            match record["state"].as_str() {
                Some("completed") => return Ok(()),
                Some("queued" | "running") => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    record = state.system.call(Call::Status { id: id.clone() }).await?;
                }
                _ => {
                    let detail = record["result"]["detail"]
                        .as_str()
                        .unwrap_or("the file could not be removed")
                        .to_owned();
                    return Err(Error::new(StatusCode::CONFLICT, "media-in-use", detail));
                }
            }
        }
        Err(Error::new(
            StatusCode::CONFLICT,
            "unavailable",
            "the server is busy; try again",
        ))
    }
    .await;
    audit(
        state,
        Some(actor),
        "vm-iso-delete",
        client,
        if outcome.is_ok() { "ok" } else { "refused" },
    )
    .await;
    outcome.map(|()| StatusCode::NO_CONTENT)
}

async fn remove_iso(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(file): UrlPath<String>,
) -> Result<StatusCode> {
    if !valid_iso_name(&file) && disk_format(&file).is_none() {
        return Err(Error::bad_request("request-invalid", "not an ISO name"));
    }
    remove(&state, signed_in.account.name, client, "iso", file).await
}

async fn remove_rom(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(file): UrlPath<String>,
) -> Result<StatusCode> {
    if !file.to_ascii_lowercase().ends_with(".rom") || file.contains('/') || file.starts_with('.') {
        return Err(Error::bad_request("request-invalid", "not a ROM name"));
    }
    remove(&state, signed_in.account.name, client, "rom", file).await
}

// ---------------------------------------------------------------- download

/// Whether the server may download from an address: public unicast only,
/// never loopback, private, link-local (cloud metadata), shared, multicast
/// or reserved ranges, also when written as IPv4 inside IPv6.
pub fn public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
                let v4 = std::net::Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                );
                return public_ip(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x0100 && s[1..4] == [0, 0, 0])
                || s[0..6] == [0, 0, 0, 0, 0, 0])
        }
    }
}

/// An address checked for downloading: http(s), no credentials, and the
/// host's addresses all public. Returns the host, port and the address the
/// connection is pinned to, so DNS cannot answer differently later.
pub async fn resolve_hop(
    url: &url::Url,
) -> std::result::Result<(String, u16, std::net::IpAddr), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https addresses can be downloaded".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("addresses with a user name or password are not downloaded".into());
    }
    let port = url
        .port_or_known_default()
        .ok_or("the address has no port")?;
    let (host, addrs): (String, Vec<std::net::IpAddr>) = match url.host() {
        Some(url::Host::Ipv4(a)) => (a.to_string(), vec![a.into()]),
        Some(url::Host::Ipv6(a)) => (a.to_string(), vec![a.into()]),
        Some(url::Host::Domain(d)) => {
            let found = tokio::net::lookup_host((d, port))
                .await
                .map_err(|e| format!("{d}: {e}"))?;
            (d.to_owned(), found.map(|s| s.ip()).collect())
        }
        None => return Err("the address has no host".into()),
    };
    if addrs.is_empty() {
        return Err(format!("{host} has no address"));
    }
    if let Some(bad) = addrs.iter().find(|a| !public_ip(**a)) {
        return Err(format!(
            "{host} is on a private or local network ({bad}); the server downloads only from the internet"
        ));
    }
    Ok((host, port, addrs[0]))
}

fn valid_sha256(s: &str) -> bool {
    s.is_empty() || (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `POST /vms/library/downloads`: the server downloads the image itself.
async fn download(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<IsoDownloadRequest>,
) -> Result<StatusCode> {
    let url = url::Url::parse(&req.url)
        .map_err(|_| Error::bad_request("request-invalid", "not a web address"))?;
    if req.url.len() > 2048 {
        return Err(Error::bad_request(
            "request-invalid",
            "the address is too long",
        ));
    }
    resolve_hop(&url)
        .await
        .map_err(|why| Error::bad_request("url-refused", why))?;
    if !valid_iso_name(&req.name) && disk_format(&req.name).is_none() {
        return Err(Error::bad_request(
            "request-invalid",
            "Use an ISO, QCOW2, VMDK, VHDX, raw or img filename.",
        ));
    }
    if !valid_sha256(&req.sha256) {
        return Err(Error::bad_request(
            "request-invalid",
            "a SHA-256 is 64 hex digits",
        ));
    }
    let dir = library_dir();
    require_library(&dir)?;
    if dir.join(&req.name).exists() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "iso-exists",
            format!("{} is already in the library", req.name),
        ));
    }
    let expected = req.sha256.to_ascii_lowercase();
    let (transfer, limit) =
        begin_transfer(&req.name, url.as_str(), None, &expected, free_bytes(&dir))?;
    let (partial, handle) = match open_partial(&dir, &req.name, &transfer) {
        Ok(p) => p,
        Err(e) => {
            end_transfer(&req.name);
            return Err(e);
        }
    };
    drop(handle);
    audit(
        &state,
        Some(signed_in.account.name),
        "vm-iso-download",
        client,
        "started",
    )
    .await;
    let now = state.now();
    tokio::spawn(async move {
        let name = req.name.clone();
        let mut partial = partial;
        match fetch(
            &dir,
            url,
            &name,
            &expected,
            &transfer,
            limit,
            &partial.path,
            now,
        )
        .await
        {
            Ok(()) => {
                partial.done = true;
                end_transfer(&name);
            }
            Err(e) => {
                tracing::warn!(name, error = e, "ISO download failed");
                let _ = std::fs::remove_file(&partial.path);
                partial.done = true;
                fail_transfer(&name, e);
            }
        }
    });
    Ok(StatusCode::ACCEPTED)
}

/// Downloads hop by hop: each redirect target is checked like the first
/// address, and the connection goes to the address checked, never to what
/// DNS or a proxy might say later.
#[allow(clippy::too_many_arguments)]
async fn fetch(
    dir: &Path,
    mut url: url::Url,
    name: &str,
    expected: &str,
    transfer: &str,
    limit: u64,
    partial: &Path,
    now: i64,
) -> std::result::Result<(), String> {
    let started = Instant::now();
    let headers = dir.join(".transfers").join(format!("{name}.headers"));
    for _hop in 0..10 {
        let (host, port, addr) = resolve_hop(&url).await?;
        let pinned = match addr {
            std::net::IpAddr::V6(a) => format!("{host}:{port}:[{a}]"),
            std::net::IpAddr::V4(a) => format!("{host}:{port}:{a}"),
        };
        let left = MAX_TRANSFER_SECONDS
            .saturating_sub(started.elapsed().as_secs())
            .max(1);
        let mut child = tokio::process::Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--globoff",
                "--noproxy",
                "*",
                "--proto",
                "=http,https",
                "--max-redirs",
                "0",
            ])
            .args([
                "--resolve",
                &pinned,
                "--max-filesize",
                &limit.to_string(),
                "--max-time",
                &left.to_string(),
            ])
            .args([
                "--dump-header",
                &headers.to_string_lossy(),
                "--output",
                &partial.to_string_lossy(),
            ])
            .args(["--write-out", "%{http_code} %{redirect_url}"])
            .arg(url.as_str())
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("curl: {e}"))?;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status.map_err(|e| e.to_string())?,
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    let total = std::fs::read_to_string(&headers).ok().and_then(|h| content_length(&h));
                    let got = tokio::fs::metadata(partial).await.map(|m| m.len()).unwrap_or(0);
                    set_transfer(name, |t| {
                        t.received_bytes = got;
                        t.total_bytes = total;
                    });
                    if got > limit {
                        let _ = child.kill().await;
                        let _ = std::fs::remove_file(&headers);
                        return Err("the image is larger than the room reserved for it".into());
                    }
                }
            }
        };
        let mut out = String::new();
        if let Some(mut o) = child.stdout.take() {
            let _ = o.read_to_string(&mut out).await;
        }
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err).await;
        }
        let _ = std::fs::remove_file(&headers);
        let (code, redirect) = out.split_once(' ').unwrap_or((out.as_str(), ""));
        if code.starts_with('3') && !redirect.trim().is_empty() {
            url = url
                .join(redirect.trim())
                .map_err(|_| "a redirect went to an invalid address".to_string())?;
            continue;
        }
        if !status.success() {
            return Err(err.trim().trim_start_matches("curl: ").to_owned());
        }
        set_transfer(name, |t| t.state = "verifying".into());
        let (d, p, n, ex, tr) = (
            dir.to_owned(),
            partial.to_owned(),
            name.to_owned(),
            expected.to_owned(),
            transfer.to_owned(),
        );
        let source = url.to_string();
        return tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
            let mut f = std::fs::File::open(&p).map_err(|e| e.to_string())?;
            let mut hasher = Sha256::new();
            std::io::copy(&mut f, &mut hasher).map_err(|e| e.to_string())?;
            let sum = hex(&hasher.finalize());
            if !ex.is_empty() && sum != ex {
                return Err(format!(
                    "the download's SHA-256 is {sum}, not the expected {ex}"
                ));
            }
            finish_file(
                &d,
                &p,
                &n,
                &Meta {
                    sha256: sum,
                    added_at: now,
                    source,
                    transfer: tr,
                },
            )
            .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    Err("too many redirects".into())
}

/// The last `Content-Length` in a header dump.
fn content_length(headers: &str) -> Option<u64> {
    headers
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())?
        })
        .next_back()
}

// ---------------------------------------------------------------- overview

fn gib(bytes: u64) -> String {
    let g = bytes as f64 / (1u64 << 30) as f64;
    if (g - g.round()).abs() < 0.05 {
        format!("{} GiB", g.round())
    } else {
        format!("{g:.1} GiB")
    }
}

/// Apps and VMs together, from the two overviews.
pub fn workload_list(apps: Option<&AppsOverview>, vms: Option<&VmsOverview>) -> Workloads {
    let mut items = Vec::new();
    for a in apps.map(|a| a.installed.as_slice()).unwrap_or_default() {
        items.push(Workload {
            kind: "app".into(),
            id: a.id.clone(),
            name: a.name.clone(),
            status: a.status.clone(),
            detail: a.version.clone(),
            url: if a.status == "running" {
                a.web_url.clone().unwrap_or_default()
            } else {
                String::new()
            },
            page: "apps".into(),
        });
    }
    for v in vms.map(|v| v.vms.as_slice()).unwrap_or_default() {
        if v.template {
            continue;
        }
        let status = serde_json::to_value(v.state)
            .ok()
            .and_then(|s| s.as_str().map(String::from))
            .unwrap_or_default();
        items.push(Workload {
            kind: "vm".into(),
            id: v.name.clone(),
            name: v.name.clone(),
            status,
            detail: format!(
                "{} CPU{} · {}",
                v.vcpus,
                if v.vcpus == 1 { "" } else { "s" },
                gib(v.memory_bytes)
            ),
            url: String::new(),
            page: "vms".into(),
        });
    }
    let count = |kind: &str, running: &[&str]| {
        let all: Vec<&Workload> = items.iter().filter(|w| w.kind == kind).collect();
        (
            all.iter()
                .filter(|w| running.contains(&w.status.as_str()))
                .count() as u32,
            all.len() as u32,
        )
    };
    let (apps_running, apps_total) = count("app", &["running"]);
    let (vms_running, vms_total) = count("vm", &["running"]);
    Workloads {
        items,
        apps_running,
        apps_total,
        vms_running,
        vms_total,
    }
}

async fn workloads(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<Workloads>> {
    if signed_in.account.role != Role::Admin {
        return Ok(Json(workload_list(None, None)));
    }
    let (apps, vms) = tokio::join!(
        query::<AppsOverview>(&state, "apps", json!({ "refresh": false })),
        query::<VmsOverview>(&state, "vms", json!({})),
    );
    if let Err(e) = &apps {
        tracing::debug!(message = %e.message, "no apps for the overview");
    }
    Ok(Json(workload_list(apps.ok().as_ref(), vms.ok().as_ref())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{InstalledApp, VmAutostart, VmState, VmSummary};

    #[test]
    fn roms_are_checked() {
        let mut rom = vec![0u8; 64 * 1024];
        rom[0] = 0x55;
        rom[1] = 0xaa;
        assert!(check_rom(&rom).is_ok());
        rom[0] = 0;
        assert!(check_rom(&rom).unwrap_err().contains("55 AA"));
        assert!(check_rom(&[0x55, 0xaa]).is_err());
    }

    #[test]
    fn tickets_are_single_use_and_bound_to_the_session() {
        let session = [7u8; 32];
        let ticket = |vm: &str, expires: Instant| {
            let t = random::token();
            TICKETS.lock().unwrap().insert(
                t.clone(),
                Ticket {
                    vm: vm.into(),
                    session,
                    expires,
                },
            );
            t
        };
        let t = ticket("win11", Instant::now() + TICKET_LIFETIME);
        assert!(!redeem(&t, "win11", &[8u8; 32]), "another session");
        let t = ticket("win11", Instant::now() + TICKET_LIFETIME);
        assert!(!redeem(&t, "deb", &session), "another VM");
        let t = ticket("win11", Instant::now() + TICKET_LIFETIME);
        assert!(redeem(&t, "win11", &session));
        assert!(!redeem(&t, "win11", &session), "used once");
        let t = ticket("win11", Instant::now() - Duration::from_secs(1));
        assert!(!redeem(&t, "win11", &session), "expired");
    }

    #[test]
    fn websocket_origin_must_match() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "tower.local".parse().unwrap());
        assert!(!same_origin(&h), "no origin");
        h.insert(header::ORIGIN, "https://tower.local".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "http://tower.local".parse().unwrap());
        assert!(!same_origin(&h), "plain HTTP with the same host");
        h.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!same_origin(&h));
        h.insert(header::HOST, "tower.local:4443".parse().unwrap());
        h.insert(header::ORIGIN, "https://tower.local".parse().unwrap());
        assert!(!same_origin(&h), "another port");
    }

    #[test]
    fn library_listing_and_exclusive_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(list_library(d).dataset.is_none());
        assert!(require_library(d).is_err());
        std::fs::write(d.join(LIBRARY_MARKER), "tank/vm-library").unwrap();
        for sub in [".transfers", ".meta", "vbios"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let partial = d.join(".transfers/debian.iso.partial");
        std::fs::write(&partial, b"iso").unwrap();
        let meta = |sha: &str| Meta {
            sha256: sha.into(),
            added_at: 42,
            source: "https://example.org/debian.iso".into(),
            transfer: "t1".into(),
        };
        finish_file(d, &partial, "debian.iso", &meta("abc")).unwrap();
        std::fs::write(d.join("vbios/gpu.rom"), b"rom").unwrap();
        std::fs::write(d.join("notes.txt"), b"x").unwrap();
        let lib = list_library(d);
        assert_eq!(lib.dataset.as_deref(), Some("tank/vm-library"));
        assert_eq!(lib.images.len(), 1);
        let i = &lib.images[0];
        assert_eq!(
            (i.name.as_str(), i.size_bytes, i.sha256.as_str(), i.added_at),
            ("debian.iso", 3, "abc", 42)
        );
        assert_eq!(read_meta(d, "debian.iso").transfer, "t1");
        assert_eq!(
            std::fs::metadata(d.join("debian.iso"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        assert_eq!(lib.roms[0].name, "gpu.rom");
        // A second file finishing under the same name never replaces it.
        let other = d.join(".transfers/debian.iso.partial");
        std::fs::write(&other, b"evil").unwrap();
        assert!(finish_file(d, &other, "debian.iso", &meta("def")).is_err());
        assert_eq!(std::fs::read(d.join("debian.iso")).unwrap(), b"iso");
        assert_eq!(read_meta(d, "debian.iso").sha256, "abc");
    }

    #[test]
    fn downloads_reach_only_public_addresses() {
        use std::net::IpAddr;
        for private in [
            "127.0.0.1",
            "10.0.2.2",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2001:db8::1",
            "::",
        ] {
            assert!(!public_ip(private.parse::<IpAddr>().unwrap()), "{private}");
        }
        for public in [
            "1.1.1.1",
            "151.101.1.140",
            "2a04:4e42::644",
            "::ffff:1.1.1.1",
        ] {
            assert!(public_ip(public.parse::<IpAddr>().unwrap()), "{public}");
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let refused = |u: &str| {
                let u = url::Url::parse(u).unwrap();
                async move { resolve_hop(&u).await.unwrap_err() }
            };
            assert!(
                refused("http://10.0.2.2:48091/x.iso")
                    .await
                    .contains("private")
            );
            assert!(refused("http://[::1]/x.iso").await.contains("private"));
            assert!(
                refused("http://169.254.169.254/latest/meta-data")
                    .await
                    .contains("private")
            );
            assert!(refused("file:///etc/shadow").await.contains("http"));
            assert!(refused("ftp://example.org/x.iso").await.contains("http"));
            assert!(
                refused("https://user:pass@example.org/x.iso")
                    .await
                    .contains("password")
            );
            // A name that resolves to loopback is refused like the address.
            assert!(
                refused("http://localhost:8080/x.iso")
                    .await
                    .contains("private")
            );
        });
        assert!(valid_sha256("") && valid_sha256(&"a".repeat(64)) && !valid_sha256("xyz"));
        assert_eq!(
            content_length(
                "HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 1234\r\n"
            ),
            Some(1234)
        );
    }

    #[test]
    fn transfers_are_limited_and_cleaned_up() {
        let free = 10 << 30;
        let (_, limit) = begin_transfer("limit-a.iso", "upload", None, "", free).unwrap();
        assert_eq!(
            limit,
            free - SPACE_MARGIN,
            "an unknown size reserves what the pool can spare"
        );
        assert!(
            begin_transfer("limit-a.iso", "upload", None, "", free).is_err(),
            "the same name twice"
        );
        let e = begin_transfer("limit-b.iso", "upload", Some(1 << 30), "", free).unwrap_err();
        assert_eq!(e.code, "no-space", "the first transfer holds the space");
        end_transfer("limit-a.iso");
        let (_, limit) = begin_transfer("limit-b.iso", "upload", Some(1 << 30), "", free).unwrap();
        assert_eq!(limit, 1 << 30);
        assert!(
            begin_transfer("limit-c.iso", "upload", Some(64 << 30), "", 100 << 30).is_err(),
            "over the image limit"
        );
        fail_transfer("limit-b.iso", "x".into());
        assert!(
            begin_transfer("limit-b.iso", "upload", Some(1 << 20), "", free).is_ok(),
            "a failed transfer can be tried again"
        );
        end_transfer("limit-b.iso");
        begin_transfer("limit-d.iso", "upload", Some(1 << 20), "", free).unwrap();
        begin_transfer("limit-e.iso", "upload", Some(1 << 20), "", free).unwrap();
        let e = begin_transfer("limit-f.iso", "upload", Some(1 << 20), "", free).unwrap_err();
        assert_eq!(e.code, "too-many-transfers");
        end_transfer("limit-d.iso");
        end_transfer("limit-e.iso");

        // A body longer than its reservation is cut off, whatever length the
        // request announced, and the partial file goes with the transfer.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".transfers")).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (partial, file) = open_partial(dir.path(), "big.iso", "t").unwrap();
        let path = partial.path.clone();
        let e = rt
            .block_on(receive(
                Body::from(vec![7u8; 4096]),
                tokio::fs::File::from_std(file),
                "big.iso",
                1024,
            ))
            .unwrap_err();
        assert_eq!(e.code, "no-space");
        assert!(path.exists());
        drop(partial);
        assert!(
            !path.exists(),
            "a dropped transfer removes its partial file"
        );
        let (partial, file) = open_partial(dir.path(), "ok.iso", "t").unwrap();
        let sum = rt
            .block_on(receive(
                Body::from(b"abc".to_vec()),
                tokio::fs::File::from_std(file),
                "ok.iso",
                1024,
            ))
            .unwrap();
        assert_eq!(
            sum,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        drop(partial);
    }

    #[tokio::test]
    async fn vm_history_records_only_current_managed_samples() {
        let (mut state, _) = AppState::for_tests(None);
        let now = state.now();
        state.system = crate::system::FixedSystem::default().with(
            "vm-stats",
            json!({
                "alpha":{"at":now,"cpuPercent":17.5,"memoryUsedBytes":1024},
                "beta":{"at":now-60,"cpuPercent":23},
                "other":{"at":now,"cpuPercent":99}
            }),
        );
        let summary = |name: &str| {
            json!({
                "name": name, "os": "linux", "state": "running", "description": "", "pool": "pool",
                "vcpus": 1, "memoryBytes": 4096, "diskBytes": 0, "cpuPercent": 12,
                "autostart": {"enabled": false, "order": 0, "delaySeconds": 0},
                "template": false, "addresses": [], "passthrough": []
            })
        };
        let overview = serde_json::from_value(
            json!({"kvm":true,"vms":[summary("alpha"),summary("beta")],"jobs":[]}),
        )
        .unwrap();
        record_metrics(&state, &overview).await.unwrap();
        state
            .store
            .run(move |db| {
                for range in ["1h", "24h", "7d"] {
                    let v = crate::history::read(db, "vm:alpha", now, range)?;
                    assert_eq!(v["latest"]["cpuPercent"], 17.5);
                    assert_eq!(v["latest"]["memoryUsedBytes"], 1024.);
                }
                for key in ["vm:beta", "vm:other"] {
                    assert!(crate::history::read(db, key, now, "1h")?["latest"].is_null());
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn consoles_close_when_the_session_ends() {
        let (state, _) = AppState::for_tests(None);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let token = [9u8; 32];
            let now = state.now();
            state
                .store
                .run(move |conn| {
                    let id = crate::store::insert_account(conn, "anna", Role::Admin, "x", now)?;
                    crate::store::insert_session(conn, &token, id, "csrf", now, "test")
                })
                .await
                .unwrap();
            assert!(session_allows_console(&state, token).await);
            state
                .store
                .run(move |conn| crate::store::delete_session(conn, &token))
                .await
                .unwrap();
            assert!(!session_allows_console(&state, token).await, "signed out");
            assert!(
                !session_allows_console(&state, [1u8; 32]).await,
                "never existed"
            );
        });
    }

    #[test]
    fn workloads_combine_apps_and_vms() {
        let app = InstalledApp {
            id: "jellyfin".into(),
            name: "Jellyfin".into(),
            version: "10.11".into(),
            status: "running".into(),
            web_url: Some("https://tower-jellyfin.local/".into()),
            web_port: None,
            plain_url: None,
            dataset: "tank/apps/jellyfin".into(),
            gpu: false,
            coral: None,
            lan_address: None,
            storage: vec![],
            update: None,
            update_expansions: vec![],
            manual_migrations: false,
            update_policy: Default::default(),
            has_icon: true,
            advanced: None,
        };
        let apps = AppsOverview {
            catalogue: vec![],
            catalogue_problem: None,
            installed: vec![app],
            plain_web_ports: false,
        };
        let vm = |name: &str, state: VmState, template: bool| VmSummary {
            cpu_percent: None,
            memory_used_bytes: None,
            installing: Some(false),
            iso_attached: Some(false),
            name: name.into(),
            description: String::new(),
            os: VmOs::Linux,
            state,
            pool: "tank".into(),
            vcpus: 4,
            memory_bytes: 8 << 30,
            disk_bytes: 0,
            autostart: VmAutostart {
                enabled: false,
                order: 0,
                delay_seconds: 0,
            },
            template,
            addresses: vec![],
            passthrough: vec![],
        };
        let vms = VmsOverview {
            kvm: true,
            kvm_problem: None,
            vms: vec![
                vm("win11", VmState::Running, false),
                vm("deb", VmState::Stopped, false),
                vm("tpl", VmState::Stopped, true),
            ],
            jobs: vec![],
            foreign: vec![],
        };
        let w = workload_list(Some(&apps), Some(&vms));
        assert_eq!(w.items.len(), 3, "templates are not workloads");
        assert_eq!(
            (w.apps_running, w.apps_total, w.vms_running, w.vms_total),
            (1, 1, 1, 2)
        );
        let win = w.items.iter().find(|i| i.id == "win11").unwrap();
        assert_eq!(
            (win.status.as_str(), win.detail.as_str(), win.page.as_str()),
            ("running", "4 CPUs · 8 GiB", "vms")
        );
        assert_eq!(w.items[0].url, "https://tower-jellyfin.local/");
        assert!(workload_list(None, None).items.is_empty());
    }
}
