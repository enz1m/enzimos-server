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
use axum::response::Response;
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
        .route("/device/ai/v1/models", get(list_models))
        .route("/device/ai/v1/chat/completions", post(chat))
        .route("/device/ai/v1/audio/transcriptions", post(transcribe))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

async fn list_models(State(state): State<AppState>, auth: DeviceAuth) -> Result<Response> {
    auth.require(DeviceFeature::Ai)?;
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let response = forward(&socket, "GET", "/v1/models", None, Bytes::new()).await?;
    relay(response, Vec::new())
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
    let socket = state.ai.socket.clone().ok_or_else(unavailable)?;
    let turn = tokio::time::timeout(ANSWER, async {
        let device = state
            .ai
            .device_turn(&auth.device.id)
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
    state.ai.count(&auth.device.id, state.now());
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
