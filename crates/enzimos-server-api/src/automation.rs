//! Admin-only dashboard transport. Provisioning has no HTTP route.
use crate::{AppState, auth::Admin, error::Result, system::Call};
use axum::{Json, Router, extract::State, http::header, routing::post};
use serde_json::Value;
pub fn routes() -> Router<AppState> {
    Router::new().route("/automation", post(handle))
}
async fn handle(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Json(request): Json<Value>,
) -> Result<impl axum::response::IntoResponse> {
    let session = data_encoding::HEXLOWER.encode(&admin.token_hash);
    let response = state
        .system
        .call(Call::Automation {
            actor: admin.account.name,
            session,
            request,
        })
        .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)))
}
