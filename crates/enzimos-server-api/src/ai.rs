//! The server's AI models for paired devices.

use axum::Router;

use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// The models paired devices can use.
pub async fn models(_state: &AppState) -> Vec<String> {
    Vec::new()
}
