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

/// Percent in use from which a pool counts as almost full.
pub const POOL_ALMOST_FULL: u8 = 95;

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
    /// True while a server without an administrator has no setup code yet. It
    /// comes once the server has looked at its disks.
    pub starting: bool,
    /// The server's host name, shown before anyone signs in.
    pub hostname: String,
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
    #[ts(optional, type = "number")]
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
/// The immutable uid128 is independent of the login name and Unix UID.
pub struct Account {
    /// Login name: lowercase letters, digits, `-` and `_`, starting with a letter.
    pub name: String,
    pub role: Role,
    /// Whether sign-in asks for an authenticator code.
    pub totp_enabled: bool,
    /// Whether the account has a share password; without one it has no
    /// SMB access.
    pub share_password: bool,
    pub uid128: String,
}
}

api_type! {
/// `GET /api/v1/session`: the signed-in account and the CSRF token to send
/// in the `x-csrf-token` header on every change.
pub struct Session {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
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
    /// The server's time zone, usually the browser's. Left as it is when
    /// absent.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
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
    /// It was the one-time password from the server's own screen; send an
    /// own one to `/api/v1/auth/login/new-password` with this token.
    #[serde(rename_all = "camelCase")]
    NewPassword { pending_token: String },
}

api_type! {
/// `POST /api/v1/auth/login/new-password`.
pub struct NewPasswordRequest {
    pub pending_token: String,
    pub new_password: String,
}
}

api_type! {
/// `GET /api/v1/settings/way-back`: whether the menu on the server's own
/// screen may give an administrator a new password.
pub struct WayBackSetting {
    pub enabled: bool,
    /// Nobody else could let this administrator in again.
    pub only_administrator: bool,
}
}

api_type! {
/// `PUT /api/v1/settings/way-back`, with the administrator's own password.
pub struct WayBackSwitch {
    pub enabled: bool,
    pub password: String,
}
}

api_type! {
/// `POST /api/v1/accounts/{name}/two-step-off`, with the administrator's own
/// password.
pub struct TwoStepOff {
    pub password: String,
}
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
    /// The URI as a QR code: an SVG with black modules on white.
    pub qr_svg: String,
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
    /// The CA certificate in PEM, for installing in a browser. Its name
    /// constraints cover the server's own names and private addresses.
    pub ca_pem: String,
    /// The authority of apps' own names (`SERVER-APP.local`), limited to
    /// `.local`. Empty from servers that predate it.
    #[serde(default)]
    pub apps_ca_pem: String,
    /// The server's [`LINK_VERSION`].
    #[serde(default = "first_link_version")]
    pub link_version: u32,
}
}

/// Like `api_type!`, for records with floating-point fields (no `Eq`).
macro_rules! api_value {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

api_type! {
/// One pool at a glance for the dashboard's top bar, pushed as part of the
/// `pools` event of `GET /api/v1/events`.
pub struct PoolGlance {
    pub name: String,
    /// Whole percent used; absent when it is not known.
    pub used_percent: Option<u8>,
    pub state: PoolState,
}
}

api_type! {
#[derive(Copy)]
pub enum PoolState {
    Good,
    Attention,
    Problem,
    Locked,
}
}

api_value! {
/// Live figures for the dashboard, pushed every few seconds as the `stats`
/// event of `GET /api/v1/events`.
pub struct SystemStats {
    pub hostname: String,
    #[ts(type = "number")]
    pub uptime_seconds: u64,
    /// One-, five- and fifteen-minute load averages.
    pub load: [f64; 3],
    pub cpu_count: u32,
    /// Busy share of all CPUs since the previous sample, 0 to 100.
    pub cpu_percent: f64,
    #[ts(type = "number")]
    pub memory_total_bytes: u64,
    #[ts(type = "number")]
    pub memory_available_bytes: u64,
    pub network: Vec<InterfaceStats>,
}
}

api_value! {
/// Throughput of one physical network interface.
pub struct InterfaceStats {
    pub name: String,
    pub receive_bytes_per_second: f64,
    pub transmit_bytes_per_second: f64,
}
}

/// A disk's health as the dashboard summarises it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum DiskHealth {
    /// SMART passes and no warning counters are set.
    Good,
    /// Still working, but a counter says the disk is wearing out.
    Attention,
    /// SMART reports the disk is failing.
    Failing,
    /// No SMART data, as with many USB enclosures and virtual disks.
    Unknown,
}

api_value! {
/// One physical disk.
pub struct Disk {
    /// Kernel name, such as `sda` or `nvme0n1`.
    pub name: String,
    /// Stable identity used in plans: the WWN or the serial number.
    pub id: String,
    pub model: String,
    pub serial: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// Spinning disk rather than flash.
    pub rotational: bool,
    /// `sata`, `nvme`, `usb`, `virtio`, ...
    pub transport: String,
    pub health: DiskHealth,
    /// Why the health is not `good`, in short English phrases.
    pub health_notes: Vec<String>,
    #[ts(optional, type = "number")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_celsius: Option<i64>,
    #[ts(optional, type = "number")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_on_hours: Option<u64>,
    /// Spun down now; its SMART figures are from before it slept.
    #[serde(default)]
    pub asleep: bool,
    #[ts(skip)]
    pub slot: Option<u32>,
}
}

/// How urgent a notification is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum NotificationLevel {
    Info,
    Success,
    Warning,
    Error,
}

api_type! {
/// A message for the dashboard and for paired desktops. Sent as the
/// `notification` event of `GET /api/v1/events` and listed by
/// `GET /api/v1/notifications`.
pub struct Notification {
    #[ts(type = "number")]
    pub id: i64,
    /// Unix seconds.
    #[ts(type = "number")]
    pub at: i64,
    pub level: NotificationLevel,
    pub title: String,
    pub body: String,
    pub read: bool,
}
}

mod agents;
mod ai;
mod alerts;
mod apps;
mod devices;
pub mod outbound;
mod peers;
mod sandboxes;
mod smart_pools;
mod storage;
mod updates;
pub use agents::*;
pub use ai::*;
pub use alerts::*;
mod vms;
pub use apps::*;
pub use devices::*;
pub use peers::*;
pub use sandboxes::*;
pub use smart_pools::*;
pub use storage::*;
pub use updates::*;
pub use vms::*;
