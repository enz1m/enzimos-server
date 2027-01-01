//! System updates: what the server runs, what the channel offers, the restore
//! point and the update schedule.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

macro_rules! api_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

api_type! {
pub struct Release {
    pub channel: String,
    #[ts(type = "number")]
    pub sequence: u64,
    /// `YYYY-MM-DD`.
    pub released: String,
}
}

api_type! {
pub struct PackageChange {
    pub name: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: String,
}
}

api_type! {
/// What the channel offered when it was last asked.
pub struct UpdateCheck {
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Unix seconds.
    #[ts(type = "number")]
    pub at: i64,
    /// The release offered, when the channel answered.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<Release>,
    #[serde(default)]
    pub summary: String,
    /// Empty when the server runs the offered release.
    pub changes: Vec<PackageChange>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
}

api_type! {
/// The one restore point: the system as it was before the last update.
pub struct RestorePoint {
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Release>,
}
}

/// How the last update or roll back ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum UpdateOutcomeKind {
    Updated,
    RolledBack,
    Interrupted,
    /// The release could not be installed; the server returned to the restore point.
    NotInstalled,
    /// The updated system did not start; the server returned to the restore point.
    FailedToStart,
}

api_type! {
pub struct UpdateOutcome {
    pub outcome: UpdateOutcomeKind,
    #[ts(type = "number")]
    pub at: i64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempted: Option<Release>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<Release>,
}
}

api_type! {
/// The server’s automatic update preferences.
pub struct UpdateSchedule {
    pub enabled: bool,
    /// `HH:MM`, in the server's time zone.
    pub time: String,
}
}

api_type! {
pub struct UpdateSource {
    pub url: String,
    /// Set by an administrator instead of the default channel.
    pub custom: bool,
    /// The signing key's fingerprint, for a custom source.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}
}

api_type! {
/// `GET /api/v1/updates`.
pub struct UpdateStatus {
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_at: Option<i64>,
    /// False on servers installed before updates were possible (alpha-1 on
    /// ext4): they are reinstalled instead.
    pub supported: bool,
    pub checking: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_required: Option<bool>,
    #[serde(default)]
    pub kernel: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<Release>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<UpdateCheck>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<RestorePoint>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<UpdateOutcome>,
    pub schedule: UpdateSchedule,
    /// An automatic update waits for a pool, but no longer than until then.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_until: Option<i64>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_notice: Option<i64>,
    pub source: UpdateSource,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_update: Option<String>,
}
}
