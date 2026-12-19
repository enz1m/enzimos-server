//! Notification agents: where the server sends its notifications besides
//! the dashboard and paired desktops.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::NotificationLevel;

/// The kinds of agent.
pub const AGENT_KINDS: &[&str] = &[
    "smtp", "ntfy", "gotify", "pushover", "discord", "telegram", "slack", "webhook",
];

/// What a notification is about, so agents can choose.
pub const EVENTS: &[&str] = &[
    "disks",
    "temperature",
    "smart",
    "burn-in",
    "pools",
    "checks",
    "power",
    "network",
    "apps",
    "automation",
    "replication",
    "vms",
    "updates",
    "backups",
    "devices",
    "system",
    "summary",
];

/// A configured agent. Secret settings are never sent back; `secretsSet`
/// names the ones that hold a value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct NotificationAgent {
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
    /// One of [`AGENT_KINDS`].
    pub kind: String,
    pub enabled: bool,
    /// Explicit opt-in for private RFC1918/ULA LAN hosts (ntfy, Gotify, webhook,
    /// SMTP). Default false; loopback and link-local addresses are always blocked.
    #[serde(default)]
    pub allow_local_network: bool,
    /// The least urgent notification it receives.
    pub min_level: NotificationLevel,
    /// Which of [`EVENTS`] it receives.
    pub events: Vec<String>,
    /// The kind's settings without secrets (server, topic, address...).
    #[ts(type = "Record<string, string>")]
    pub config: serde_json::Map<String, serde_json::Value>,
    pub secrets_set: Vec<String>,
    /// The last send's error, if it failed.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `POST /api/v1/alerts/agents` and `PUT /api/v1/alerts/agents/{id}`. A
/// secret left empty keeps its stored value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AgentRequest {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    #[serde(default)]
    pub allow_local_network: bool,
    pub min_level: NotificationLevel,
    pub events: Vec<String>,
    #[ts(type = "Record<string, string>")]
    pub config: serde_json::Map<String, serde_json::Value>,
    /// Secret settings to clear rather than keep.
    #[serde(default)]
    #[ts(optional)]
    pub clear: Option<Vec<String>>,
}

/// `GET`/`PUT /api/v1/alerts/settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AlertSettings {
    /// The local hour (0–23) of the daily summary; none for no summary.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_hour: Option<u8>,
}
