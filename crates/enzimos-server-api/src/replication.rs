//! No raw peer identity, stream path or transport scope comes from JSON.
use crate::{
    AppState,
    auth::Admin,
    devices::DeviceAuth,
    error::{Error, Result},
    peers::open_paired,
    store,
    system::Call,
};
use axum::{Json, Router, extract::State, http::header, response::IntoResponse, routing::post};
use enzimos_server_link::{Paired, client::fingerprint};
use enzimos_server_protocol::DeviceFeature;
use serde_json::{Value, json};
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/replication", post(admin))
        .route("/peer/replication", post(incoming))
}
fn denied() -> Error {
    Error::forbidden("A current linked server is required")
}
async fn link(
    state: &AppState,
    peer: Option<&str>,
    device: Option<&str>,
) -> Result<(String, Paired)> {
    let peer = peer.map(str::to_owned);
    let device = device.map(str::to_owned);
    let (row, cert) = state
        .store
        .run(move |conn| {
            let row = store::peers(conn)?
                .into_iter()
                .find(|p| {
                    peer.as_ref().is_some_and(|id| id == &p.id)
                        || device.as_ref().is_some_and(|id| id == &p.device_id)
                })
                .ok_or_else(denied)?;
            let d = store::device(conn, &row.device_id)?
                .filter(|d| d.features.contains(&DeviceFeature::Peer))
                .ok_or_else(denied)?;
            if !store::account_by_id(conn, d.account_id)?.is_some_and(|a| !a.disabled) {
                return Err(denied());
            }
            Ok((row, d.cert_sha256))
        })
        .await?;
    let paired = open_paired(state, &row)?;
    let identity = json!({"peer":row.id,"device":row.device_id,"certificate":data_encoding::HEXLOWER.encode(&cert),
        "local_ca":state.pki.as_ref().ok_or_else(denied)?.ca_fingerprint()?,
        "client_certificate":fingerprint(&paired.certificate).map_err(|_|denied())?,
        "remote_ca":fingerprint(&paired.ca_pem).map_err(|_|denied())?});
    Ok((identity.to_string(), paired))
}
async fn local(state: &AppState, scope: &str, identity: String, request: Value) -> Result<Value> {
    state
        .system
        .call(Call::Replication {
            scope: scope.into(),
            identity,
            request,
        })
        .await
}
pub async fn fence(state: &AppState, device: &str) -> Result<()> {
    local(state, "fence", device.into(), json!({"action":"unlink"}))
        .await
        .map(drop)
}
async fn incoming(
    State(state): State<AppState>,
    auth: DeviceAuth,
    Json(v): Json<Value>,
) -> Result<impl IntoResponse> {
    auth.require(DeviceFeature::Peer)?;
    let (identity, _) = link(&state, None, Some(&auth.device.id)).await?;
    let result = local(&state, "peer", identity, v).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}
async fn admin(
    State(state): State<AppState>,
    _admin: Admin,
    Json(v): Json<Value>,
) -> Result<impl IntoResponse> {
    let out = if v["action"] == "list" {
        local(&state, "admin", String::new(), v).await?
    } else {
        let (identity, paired) = link(&state, v["peer"].as_str(), None).await?;
        if v["action"] == "offers" {
            paired
                .client()
                .map_err(|_| denied())?
                .json::<Value>(
                    "POST",
                    "/api/v1/peer/replication",
                    Some(&json!({"action":"offers"})),
                )
                .await
                .map_err(|_| denied())?
        } else {
            local(&state, "admin", identity, v).await?
        }
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(out)))
}
