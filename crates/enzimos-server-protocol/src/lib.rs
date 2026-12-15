//! Request and response types of the enzimOS Server HTTP API.
//!
//! The web UI's TypeScript types are generated from these definitions by
//! `cargo test` (ts-rs), so the two cannot drift. CI fails when the committed
//! bindings under `web/src/lib/api/generated/` differ from a fresh export.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The API version prefix every route lives under.
pub const API_PREFIX: &str = "/api/v1";

/// The request header that carries the session's CSRF token on every change.
pub const CSRF_HEADER: &str = "x-csrf-token";

macro_rules! api_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

api_type! {
/// `GET /api/v1/health`: liveness and identity, readable without signing in.
pub struct Health {
    /// Always `"ok"` when the service answers.
    pub status: String,
    /// The server's version string.
    pub version: String,
    /// True until the first administrator has been created.
    pub setup_required: bool,
}
}

api_type! {
/// The body of every error response.
pub struct ApiError {
    /// A stable machine-readable code, such as `not-found`.
    pub code: String,
    /// A short English description for logs; the UI shows its own text per code.
    pub message: String,
    /// Seconds to wait before retrying, for `too-many-attempts`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retry_after: Option<u64>,
}
}

/// What a server account may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum Role {
    /// Manages the server.
    Admin,
    /// Uses shares, apps and devices granted to them.
    Member,
}

api_type! {
/// A server account as the signed-in user sees it.
pub struct Account {
    /// Login name: lowercase letters, digits, `-` and `_`, starting with a letter.
    pub name: String,
    pub role: Role,
    /// Whether sign-in asks for an authenticator code.
    pub totp_enabled: bool,
}
}

api_type! {
/// `GET /api/v1/session`: the signed-in account and the CSRF token to send
/// in the `x-csrf-token` header on every change.
pub struct Session {
    pub account: Account,
    pub csrf_token: String,
}
}

api_type! {
/// `POST /api/v1/setup`: creates the first administrator. The token is shown
/// on the server's own console, so only someone at the server can claim it.
pub struct SetupRequest {
    pub setup_token: String,
    pub name: String,
    pub password: String,
}
}

api_type! {
/// `POST /api/v1/auth/login`.
pub struct LoginRequest {
    pub name: String,
    pub password: String,
}
}

/// The outcome of a password or second-factor step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum LoginResponse {
    /// Signed in; the session cookie is set.
    #[serde(rename_all = "camelCase")]
    SignedIn { session: Session },
    /// The password was right; send a code to `/api/v1/auth/login/totp`
    /// with this pending token within five minutes.
    #[serde(rename_all = "camelCase")]
    TotpRequired { pending_token: String },
}

api_type! {
/// `POST /api/v1/auth/login/totp`: an authenticator code or a recovery code.
pub struct TotpLoginRequest {
    pub pending_token: String,
    pub code: String,
}
}

api_type! {
/// `POST /api/v1/auth/totp/setup`: a new secret to add to an authenticator.
/// It takes effect only after `/api/v1/auth/totp/enable` confirms a code.
pub struct TotpSetup {
    /// Base32 secret for manual entry.
    pub secret: String,
    /// `otpauth://` URI for a QR code.
    pub uri: String,
}
}

api_type! {
/// `POST /api/v1/auth/totp/enable` and `/api/v1/auth/totp/disable`.
pub struct TotpCodeRequest {
    pub code: String,
}
}

api_type! {
/// Single-use recovery codes, shown once when two-factor sign-in is enabled.
pub struct RecoveryCodes {
    pub codes: Vec<String>,
}
}

api_type! {
/// `POST /api/v1/auth/password`.
pub struct PasswordChangeRequest {
    pub current_password: String,
    pub new_password: String,
}
}

api_type! {
/// `GET /api/v1/tls`: the server's certificate authority, readable without
/// signing in. Devices compare the fingerprint with the one the server's
/// console shows before trusting it.
pub struct TlsInfo {
    /// SHA-256 of the CA certificate (DER), lowercase hex.
    pub ca_fingerprint: String,
    /// The CA certificate in PEM, for installing in a browser.
    pub ca_pem: String,
}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_response_is_tagged_by_status() {
        let json = serde_json::to_value(LoginResponse::TotpRequired {
            pending_token: "p".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"status": "totpRequired", "pendingToken": "p"})
        );
    }

    #[test]
    fn retry_after_is_omitted_when_absent() {
        let json = serde_json::to_value(ApiError {
            code: "x".into(),
            message: "y".into(),
            retry_after: None,
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"code": "x", "message": "y"}));
    }
}
