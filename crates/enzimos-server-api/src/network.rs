//! The server's network for administrators, and the bridges VMs and apps can
//! attach to. Changes go through the operation flow (`network-change`); each
//! waits for the dashboard to keep it and is undone otherwise.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Value;

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::Result;
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/network", get(overview))
        .route("/network/bridges", get(bridges))
        .route("/network/confirm", post(keep))
        .route("/network/undo", post(undo))
}

/// `GET /api/v1/network`: interfaces, bridges and a change waiting to be kept.
async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>> {
    Ok(Json(state.system.query("network").await?))
}

/// `GET /api/v1/network/bridges`: each bridge's name, ports, addresses,
/// purpose (`lan`, `vlan` or `other`) and whether this server made it.
async fn bridges(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>> {
    Ok(Json(state.system.query("network-bridges").await?))
}

#[derive(serde::Deserialize)]
struct Decision {
    id: String,
}
async fn decide(
    state: AppState,
    id: String,
    admin: String,
    client: String,
    keep: bool,
) -> Result<Json<Value>> {
    let result = state.system.call(Call::NetworkConfirm { keep, id }).await;
    let action = if keep { "network-keep" } else { "network-undo" };
    audit(
        &state,
        Some(admin),
        action,
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    Ok(Json(result?))
}

/// `POST /api/v1/network/confirm`: keeps the waiting change. Reaching this
/// from the browser is the proof that the dashboard still answers.
async fn keep(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(body): Json<Decision>,
) -> Result<Json<Value>> {
    decide(state, body.id, admin.account.name, client, true).await
}

/// `POST /api/v1/network/undo`: puts the old settings back now.
async fn undo(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(body): Json<Decision>,
) -> Result<Json<Value>> {
    decide(state, body.id, admin.account.name, client, false).await
}
