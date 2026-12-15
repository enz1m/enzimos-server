//! Request and response types of the enzimOS Server HTTP API.
//!
//! The web UI's TypeScript types are generated from these definitions by
//! `cargo test` (ts-rs), so the two cannot drift. CI fails when the committed
//! bindings under `web/src/lib/api/generated/` differ from a fresh export.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The API version prefix every route lives under.
pub const API_PREFIX: &str = "/api/v1";

/// `GET /api/v1/health`: liveness and identity, readable without signing in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// Always `"ok"` when the service answers.
    pub status: String,
    /// The server's version string.
    pub version: String,
}

/// The body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    /// A stable machine-readable code, such as `not-found`.
    pub code: String,
    /// A short English description for logs; the UI shows its own text per code.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_uses_camel_case_json() {
        let json = serde_json::to_value(Health {
            status: "ok".into(),
            version: "1".into(),
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"status": "ok", "version": "1"}));
    }
}
