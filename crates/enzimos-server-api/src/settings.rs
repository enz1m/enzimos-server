//! Server-wide settings for administrators.

use axum::extract::State;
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
