//! Server-wide settings for administrators.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{ServerSettings, TimeZoneRequest, TpmBindRequest};

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(read))
        .route("/settings/time-zone", put(set_time_zone))
        .route("/settings/tpm", post(bind_tpm))
        .route("/settings/logs", get(logs))
        .route("/settings/diagnostics", get(diagnostics))
        .route("/settings/ups", get(ups).put(set_ups))
}

/// `GET /api/v1/settings/ups`: the UPS settings and its state now.
async fn ups(State(state): State<AppState>, _admin: Admin) -> Result<Json<serde_json::Value>> {
    Ok(Json(state.system.query("ups").await?))
}

/// `PUT /api/v1/settings/ups`: changes how the server watches its UPS. The
/// network UPS's password goes straight to the root service.
async fn set_ups(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(params): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let result = state.system.call(Call::ConfigureUps { params }).await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "ups-set",
        client,
        outcome,
    )
    .await;
    Ok(Json(result?))
}

/// `GET /api/v1/settings/diagnostics`: the anonymised support bundle.
async fn diagnostics(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
) -> Result<axum::response::Response> {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse;
    let answer = state.system.query("diagnostics").await?;
    let data = data_encoding::BASE64
        .decode(answer["data"].as_str().unwrap_or_default().as_bytes())
        .map_err(Error::internal)?;
    let name = answer["name"]
        .as_str()
        .unwrap_or("diagnostics.tar.gz")
        .to_owned();
    audit(
        &state,
        Some(admin.account.name),
        "diagnostics-download",
        client,
        "ok",
    )
    .await;
    let mut response = data.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
            .map_err(Error::internal)?,
    );
    Ok(response)
}

#[derive(serde::Deserialize)]
struct LogsRequest {
    source: String,
    #[serde(default)]
    lines: Option<u32>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    search: Option<String>,
}

/// `GET /api/v1/settings/logs?source=…`: the newest lines of one part of
/// the server's journal.
async fn logs(
    State(state): State<AppState>,
    _admin: Admin,
    Query(q): Query<LogsRequest>,
) -> Result<Json<serde_json::Value>> {
    let answer = state
        .system
        .call(Call::Query {
            name: "logs".into(),
            params: serde_json::json!({ "source": q.source, "lines": q.lines.unwrap_or(300), "since": q.since, "search": q.search }),
        })
        .await?;
    Ok(Json(answer))
}

async fn read(State(state): State<AppState>, _admin: Admin) -> Result<Json<ServerSettings>> {
    let answer = state.system.query("time-zone").await?;
    let mut settings: ServerSettings = serde_json::from_value(answer).map_err(Error::internal)?;
    // A system service from before the query answers it with an error;
    // the settings still load, with the boot unknown.
    if let Ok(boot) = state.system.query("boot-security").await {
        settings.boot_security = serde_json::from_value(boot).unwrap_or_default();
    }
    Ok(Json(settings))
}

async fn set_time_zone(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<TimeZoneRequest>,
) -> Result<StatusCode> {
    state
        .system
        .call(Call::SetTimeZone {
            zone: req.time_zone,
        })
        .await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "time-zone-set",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Binds the disk's TPM key to this start (after the server asked for its
/// recovery key, such as after turning on Secure Boot). The recovery key
/// goes straight to the root service; it is neither logged nor stored.
async fn bind_tpm(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<TpmBindRequest>,
) -> Result<StatusCode> {
    let result = state
        .system
        .call(Call::BindTpm {
            recovery_key: req.recovery_key,
        })
        .await;
    audit(
        &state,
        Some(signed_in.account.name),
        "tpm-bind",
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    result?;
    Ok(StatusCode::NO_CONTENT)
}
