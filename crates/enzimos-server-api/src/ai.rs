//! The server's AI models for paired devices.
//!
//! The inference service runs as a system service under its own account and
//! listens on a Unix socket. Devices with the AI feature reach it through
//! `/api/v1/device/ai/v1/…`, an OpenAI-compatible subset: models, chat
//! completions and transcriptions. The API keeps no prompt or answer, only a
//! count of requests per device and day. Each device has one request in
//! flight at a time, and requests from different devices take turns, so one
//! busy computer cannot starve the others. When the service is not running
//! the answer is an error: the desktop never falls back to another provider.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use enzimos_server_protocol::DeviceFeature;
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use tokio::sync::Semaphore;
use tokio_stream::StreamExt;

use crate::AppState;
use crate::devices::DeviceAuth;
use crate::error::{Error, Result};

/// A transcription carries up to a minute of 16 kHz audio in base64.
const BODY_LIMIT: usize = 8 * 1024 * 1024;
/// Requests the service runs at once; it admits one active and one waiting.
const SERVICE_SLOTS: usize = 2;
const CONNECT: Duration = Duration::from_secs(5);
/// The longest a single answer may take, including the queue.
const ANSWER: Duration = Duration::from_secs(10 * 60);

/// The connection to the inference service and the per-device bookkeeping.
pub struct Ai {
    socket: Option<PathBuf>,
    /// Apps' token digests by app id, from the root service.
    app_tokens: Mutex<(i64, HashMap<String, String>)>,
    service: Arc<Semaphore>,
    devices: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Requests per device on `day` (days since the epoch).
    counts: Mutex<HashMap<String, (i64, u64)>>,
}

impl Default for Ai {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Ai {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self {
            socket,
            app_tokens: Mutex::default(),
            service: Arc::new(Semaphore::new(SERVICE_SLOTS)),
            devices: Mutex::default(),
            counts: Mutex::default(),
        }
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

    /// Requests `device` made today.
    pub fn requests_today(&self, device: &str, now: i64) -> u64 {
        let day = now.div_euclid(86_400);
        match self.counts.lock().expect("ai lock").get(device) {
            Some((d, n)) if *d == day => *n,
            _ => 0,
        }
    }
}

fn unavailable() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "ai-unavailable",
        "the server's AI is not running",
    )
}

/// One request to the inference service over its socket.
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

/// The models the inference service has, by id.
pub async fn models(state: &AppState) -> Vec<String> {
    let Some(socket) = state.ai.socket.as_deref() else {
        return Vec::new();
    };
    let Ok(response) = forward(socket, "GET", "/v1/models", None, Bytes::new()).await else {
        return Vec::new();
    };
    let Ok(body) = response.into_body().collect().await else {
        return Vec::new();
    };
    let value: serde_json::Value = serde_json::from_slice(&body.to_bytes()).unwrap_or_default();
    value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ai", get(status))
        .route("/device/ai/v1/models", get(list_models))
        .route("/device/ai/v1/chat/completions", post(chat))
        .route("/device/ai/v1/audio/transcriptions", post(transcribe))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

async fn status(
    State(state): State<AppState>,
    _admin: crate::auth::Admin,
) -> axum::Json<enzimos_server_protocol::AiStatus> {
    let models = models(&state).await;
    let available = match state.ai.socket.as_deref() {
        Some(socket) => tokio::net::UnixStream::connect(socket).await.is_ok(),
        None => false,
    };
    axum::Json(enzimos_server_protocol::AiStatus { available, models })
}

async fn list_models(State(state): State<AppState>, auth: DeviceAuth) -> Result<Response> {
    auth.require(DeviceFeature::Ai)?;
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let response = forward(&socket, "GET", "/v1/models", None, Bytes::new()).await?;
    relay(response, Vec::new())
}

/// The endpoint apps use, on its own plain-HTTP listener on the host:
/// `{{ai_url}}` in a template. Each app authenticates with its own token.
pub fn app_routes(state: AppState) -> Router {
    Router::new()
        .route("/v1/models", get(app_models))
        .route("/v1/chat/completions", post(app_chat))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(axum::middleware::from_fn(only_from_containers))
        .with_state(state)
}

/// The apps' AI endpoint as served: plain HTTP for apps' containers only.
/// The server has no firewall, so the endpoint itself refuses connections
/// from anywhere else (the home network), as well as requests without the
/// peer's address.
pub fn app_service(
    state: AppState,
) -> axum::extract::connect_info::IntoMakeServiceWithConnectInfo<Router, std::net::SocketAddr> {
    app_routes(state).into_make_service_with_connect_info::<std::net::SocketAddr>()
}

/// The IPv4 networks of this machine's container bridges, with their prefix
/// lengths.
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

/// Which app a bearer token belongs to.
async fn app_for(state: &AppState, headers: &axum::http::HeaderMap) -> Result<String> {
    use sha2::Digest;
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(Error::unauthorized)?;
    let digest: String = sha2::Sha256::digest(token.trim().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let find = |tokens: &HashMap<String, String>| {
        tokens
            .iter()
            .find(|(_, d)| subtle::ConstantTimeEq::ct_eq(d.as_bytes(), digest.as_bytes()).into())
            .map(|(id, _)| id.clone())
    };
    let now = state.now();
    {
        let cached = state.ai.app_tokens.lock().expect("ai lock");
        if let Some(id) = find(&cached.1) {
            return Ok(id);
        }
        if now - cached.0 < 10 {
            return Err(Error::unauthorized());
        }
    }
    let fresh: HashMap<String, String> = state
        .system
        .query("app-ai-tokens")
        .await
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let found = find(&fresh);
    *state.ai.app_tokens.lock().expect("ai lock") = (now, fresh);
    found.ok_or_else(Error::unauthorized)
}

async fn app_models(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response> {
    app_for(&state, &headers).await?;
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let response = forward(&socket, "GET", "/v1/models", None, Bytes::new()).await?;
    relay(response, Vec::new())
}

async fn app_chat(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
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

async fn chat(
    State(state): State<AppState>,
    auth: DeviceAuth,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<Response> {
    queued(&state, &auth, "/v1/chat/completions", headers, body).await
}

async fn transcribe(
    State(state): State<AppState>,
    auth: DeviceAuth,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<Response> {
    queued(&state, &auth, "/v1/audio/transcriptions", headers, body).await
}

/// Waits for the device's turn and a free slot in the service, then relays
/// the answer, streamed when the request asked for it. The turn ends when
/// the answer has been sent or the device disconnects.
async fn queued(
    state: &AppState,
    auth: &DeviceAuth,
    path: &str,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<Response> {
    auth.require(DeviceFeature::Ai)?;
    turn(state, &auth.device.id, path, headers, body).await
}

/// Waits for `client`'s turn (a device or an app) and a free slot, then
/// relays the service's answer.
async fn turn(
    state: &AppState,
    client: &str,
    path: &str,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let turn = tokio::time::timeout(ANSWER, async {
        let device = state
            .ai
            .device_turn(client)
            .acquire_owned()
            .await
            .map_err(Error::internal)?;
        let service = state
            .ai
            .service
            .clone()
            .acquire_owned()
            .await
            .map_err(Error::internal)?;
        Ok::<_, Error>((device, service))
    })
    .await
    .map_err(|_| unavailable())??;
    state.ai.count(client, state.now());
    let content_type = headers.get(header::CONTENT_TYPE).cloned();
    let response = forward(&socket, "POST", path, content_type, body).await?;
    relay(response, vec![turn])
}

type Turn = (
    tokio::sync::OwnedSemaphorePermit,
    tokio::sync::OwnedSemaphorePermit,
);

/// The service's answer, holding `turns` until its body ends.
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
    use super::from_container;

    #[test]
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
}
