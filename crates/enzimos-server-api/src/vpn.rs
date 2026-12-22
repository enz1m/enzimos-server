//! The VPN for administrators (`GET /vpn`, peers with a QR code), and for
//! paired computers, which join it by themselves (`POST /device/vpn`).
//! Settings change through the `vpn-set` operation and peers go with
//! `vpn-peer-remove`; adding a peer is a direct call because its reply
//! carries a private key that must not be kept anywhere.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::DeviceFeature;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::devices::DeviceAuth;
use crate::error::{Error, Result};
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/vpn", get(overview))
        .route("/vpn/peers", post(add_peer))
        .route("/device/vpn", post(join))
}

/// Whether the VPN is on and running, for paired devices' information.
pub async fn running(state: &AppState) -> bool {
    state
        .system
        .query("vpn")
        .await
        .is_ok_and(|v| v["enabled"] == true && v["running"] == true)
}

async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>> {
    Ok(Json(state.system.query("vpn").await?))
}

#[derive(serde::Deserialize)]
struct PeerRequest {
    name: String,
}

/// `POST /api/v1/vpn/peers`: a new peer for a phone or laptop, with its
/// configuration and a QR code to scan. The configuration holds the peer's
/// private key; it is shown once and not kept.
async fn add_peer(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(req): Json<PeerRequest>,
) -> Result<Json<Value>> {
    let result = state
        .system
        .call(Call::VpnAddPeer {
            name: req.name.clone(),
            public_key: String::new(),
            device: String::new(),
        })
        .await;
    audit(
        &state,
        Some(admin.account.name),
        "vpn-peer-add",
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    let mut reply = result?;
    let config = reply["config"].as_str().unwrap_or_default().to_owned();
    reply["qrSvg"] = json!(crate::auth::qr_svg(&config)?);
    Ok(Json(reply))
}

/// `POST /api/v1/device/vpn`: the paired computer's own peer, made or made
/// again, with its configuration (over the device's own connection).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Join {
    #[serde(default)]
    public_key: String,
}
async fn join(
    State(state): State<AppState>,
    auth: DeviceAuth,
    Json(req): Json<Join>,
) -> Result<Json<Value>> {
    if auth.device.features.contains(&DeviceFeature::Peer) {
        return Err(Error::forbidden("a linked server cannot join the VPN"));
    }
    Ok(Json(
        state
            .system
            .call(Call::VpnAddPeer {
                name: auth.device.name.clone(),
                public_key: req.public_key,
                device: auth.device.id.clone(),
            })
            .await?,
    ))
}
