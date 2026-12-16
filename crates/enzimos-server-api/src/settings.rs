//! Server-wide settings for administrators.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use enzimos_server_protocol::{ServerSettings, TimeZoneRequest};

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(read))
        .route("/settings/time-zone", put(set_time_zone))
}

async fn read(State(state): State<AppState>, _admin: Admin) -> Result<Json<ServerSettings>> {
    let answer = state.system.query("time-zone").await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
    ))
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
