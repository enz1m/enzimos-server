//! Paired devices and the pairing exchange.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Role;

/// The version of what paired computers and linked servers use from a server:
/// pairing and the `/device` and `/peer` routes. It rises only when an older
/// client or server could not work with the other; added fields and values
/// don't need it. Each side states its version and refuses one it no longer
/// supports.
pub const LINK_VERSION: u32 = 1;

/// The request header with the client's [`LINK_VERSION`]. A client without it
/// has version 1.
pub const LINK_VERSION_HEADER: &str = "x-enzimos-link-version";

/// Names the pairing handshake's purpose. Both sides must use the same.
pub const PAIRING_CONTEXT: &str = "enzimos-server";

pub(crate) fn first_link_version() -> u32 {
    1
}

/// The entries this version knows, leaving out those a newer one added.
pub fn known_entries<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let all = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(all
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

/// A role a newer server added counts as the one with fewer rights.
fn known_role<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Role, D::Error> {
    let role = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(role).unwrap_or(Role::Member))
}

macro_rules! api_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

/// What a paired device may use. The person picks these when pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum DeviceFeature {
    /// Encrypted backups to the server.
    Backups,
    /// The server's AI models.
    Ai,
    /// The account's shares in Files.
    Files,
    /// Server events as desktop notifications.
    Notifications,
    /// Another enzimOS Server linked to this one. Only a server link asks
    /// for it, alone; desktops are never offered it.
    Peer,
}

impl DeviceFeature {
    pub const ALL: [DeviceFeature; 4] = [
        DeviceFeature::Backups,
        DeviceFeature::Ai,
        DeviceFeature::Files,
        DeviceFeature::Notifications,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DeviceFeature::Backups => "backups",
            DeviceFeature::Ai => "ai",
            DeviceFeature::Files => "files",
            DeviceFeature::Notifications => "notifications",
            DeviceFeature::Peer => "peer",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([DeviceFeature::Peer])
            .find(|f| f.as_str() == value)
    }
}

api_type! {
/// `POST /api/v1/pairing`: a desktop signs in to start pairing.
pub struct PairingStart {
    pub name: String,
    pub password: String,
    /// The second factor, for accounts that have one.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_code: Option<String>,
    /// How the device calls itself, such as its host name.
    pub device_name: String,
    /// Another server links to this one, instead of a desktop pairing.
    #[serde(default)]
    pub server_link: bool,
}
}

api_type! {
/// The server is showing a code for this pairing.
pub struct PairingStarted {
    pub pairing_id: String,
    /// The server's host name, to name it while the person types the code.
    pub server: String,
    /// Unix seconds.
    #[ts(type = "number")]
    pub expires_at: i64,
}
}

api_type! {
/// `POST /api/v1/pairing/{id}/exchange`: the desktop's first handshake
/// message, base64.
pub struct PairingExchange {
    pub message: String,
}
}

api_type! {
/// The server's handshake answer and its proof that it knew the code, base64.
pub struct PairingAnswer {
    pub message: String,
    pub tag: String,
}
}

api_type! {
/// `POST /api/v1/pairing/{id}/finish`: the device's certificate request and
/// its proof over it.
pub struct PairingFinish {
    /// A PKCS#10 certificate request in PEM.
    pub request: String,
    /// base64.
    pub tag: String,
    #[serde(deserialize_with = "known_entries")]
    pub features: Vec<DeviceFeature>,
}
}

api_type! {
/// An SMB share the device's account can open.
pub struct DeviceShare {
    pub name: String,
    pub read_only: bool,
    /// The Smart Pool folder's own name. The share name can also have the
    /// pool's name in it.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}
}

/// Which kind of pool backs a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum SharePoolKind {
    Smart,
    Zfs,
    Btrfs,
    Array,
    Import,
}

/// High-level redundancy category for a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ShareProtectionLevel {
    /// Survives two or more disk failures.
    SuperSafe,
    /// Survives one disk failure.
    Protected,
    /// No disk-failure redundancy.
    Unprotected,
    /// Protection level cannot be determined.
    #[serde(other)]
    Unknown,
}

/// Specific storage layout backing a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ShareLayoutKind {
    SmartSafe,
    SmartSuperSafe,
    SmartParity,
    SmartFastMirror,
    SmartFast,
    SmartUnsafe,
    ZfsMirror,
    ZfsRaidz1,
    ZfsRaidz2,
    ZfsRaidz3,
    ZfsSingle,
    BtrfsMirror,
    BtrfsSingle,
    ArraySnapraid,
    ArrayIndependent,
    Imported,
    #[serde(other)]
    Unknown,
}

/// Operational health of the pool or home backing a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ShareHealth {
    Healthy,
    Degraded,
    Rebuilding,
    Offline,
}

/// Whether the paired account can edit files on this share right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ShareAccessState {
    Editable,
    ReadOnly,
    /// This account may edit, but its pool can't take changes at the moment.
    ReadOnlyForNow,
}

api_type! {
/// Protection, health, snapshot, backup, space and encryption metadata for one
/// share accessible to a paired device.
pub struct ShareProtection {
    /// SMB share name (`photos`).
    pub share: String,
    /// Human-readable label shown in Files.
    pub display_name: String,
    /// Backing pool name, when known.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_name: Option<String>,
    pub pool_kind: SharePoolKind,
    pub level: ShareProtectionLevel,
    pub layout: ShareLayoutKind,
    /// Disk failures tolerated by the layout right now.
    pub failures_tolerated: u8,
    pub health: ShareHealth,
    /// Rebuild/resilver progress text when `health == Rebuilding`.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild_progress: Option<String>,
    pub access: ShareAccessState,
    /// Machine-readable reason when `access == ReadOnlyForNow`
    /// (`diskMissing`, `checkFailed`, `checking`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editing_hold: Option<String>,
    /// Whether SMB Previous Versions (snapshots) are exposed for this share.
    pub previous_versions: bool,
    /// Number of snapshots currently available for this share, when known.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_count: Option<u32>,
    /// Whether this share is included in at least one configured backup policy.
    pub backup_configured: bool,
    /// Unix timestamp (seconds) of the latest successful backup covering this share.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_backup_at: Option<i64>,
    /// Available space in bytes on the backing pool/home, when known.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// Total capacity in bytes of the backing pool/home, when known.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Whether the backing pool uses at-rest encryption.
    pub encrypted: bool,
}
}

api_type! {
/// `GET /api/v1/device/shares`: per-share protection and status for a paired device.
pub struct DeviceSharesResponse {
    #[serde(deserialize_with = "known_entries")]
    pub shares: Vec<ShareProtection>,
}
}

api_type! {
/// The secrets a paired device keeps for its account.
pub struct DeviceCredentials {
    /// The SMB login, the account name.
    pub share_user: String,
    /// The account's share password, when it has one.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_password: Option<String>,
    pub shares: Vec<DeviceShare>,
}
}

api_type! {
/// What a paired device learns about itself and the server.
pub struct DeviceInfo {
    pub device: Device,
    /// The server's host name.
    pub server: String,
    #[serde(deserialize_with = "known_role")]
    pub role: Role,
    pub credentials: DeviceCredentials,
    /// Models the server offers, when the device has the AI feature.
    pub ai_models: Vec<String>,
    /// The account's backup repositories, when the device has the backups
    /// feature and the server has a place for backups.
    pub backups: Vec<BackupRepository>,
    /// True once an administrator has chosen where backups are kept.
    pub backups_ready: bool,
    /// The server runs a VPN this device can join (`POST /device/vpn`).
    #[serde(default)]
    pub vpn: bool,
    /// The server's [`LINK_VERSION`].
    #[serde(default = "first_link_version")]
    pub link_version: u32,
}
}

api_type! {
/// Pairing succeeded.
pub struct PairingResult {
    /// The device certificate in PEM, signed by the server's device authority.
    pub certificate: String,
    /// The server's certificate authority in PEM, for pinning.
    pub ca_pem: String,
    /// The port that takes device certificates; the dashboard's port does not.
    pub device_port: u16,
    pub info: DeviceInfo,
}
}

api_type! {
/// A paired device.
pub struct Device {
    pub id: String,
    pub name: String,
    pub account: String,
    #[serde(deserialize_with = "known_entries")]
    pub features: Vec<DeviceFeature>,
    /// Unix seconds.
    #[ts(type = "number")]
    pub paired_at: i64,
    /// Unix seconds; 0 when never seen after pairing.
    #[ts(type = "number")]
    pub last_seen: i64,
    /// Bytes its backups use.
    #[ts(type = "number")]
    pub backup_bytes: u64,
    /// Unix seconds until which the device may delete old backups; 0 when it may not.
    #[ts(type = "number")]
    pub cleanup_until: i64,
    /// Most bytes its backups may use; 0 for no limit but the pool's space.
    #[ts(type = "number")]
    pub quota_bytes: u64,
    /// AI requests it made today. The server keeps no prompts.
    #[ts(type = "number")]
    pub ai_requests_today: u64,
}
}

api_type! {
/// A backup repository of the account, possibly made by a device that is
/// no longer paired. Devices of the same account can restore from it.
pub struct BackupRepository {
    pub id: String,
    pub device_name: String,
    /// True for this device's own repository, the only one it can add to.
    pub own: bool,
    #[ts(type = "number")]
    pub used_bytes: u64,
}
}

api_type! {
/// `PUT /api/v1/devices/{id}/quota`.
pub struct DeviceQuota {
    #[ts(type = "number")]
    pub quota_bytes: u64,
}
}

api_type! {
/// A pairing waiting for its code, shown to the account and to administrators.
pub struct PendingPairing {
    pub id: String,
    pub account: String,
    pub device_name: String,
    /// Six digits, shown as `123 456`.
    pub code: String,
    /// Unix seconds.
    #[ts(type = "number")]
    pub expires_at: i64,
    /// Another server is linking to this one.
    #[serde(default)]
    pub server_link: bool,
}
}

api_type! {
/// `GET /api/v1/devices`.
pub struct DeviceList {
    pub devices: Vec<Device>,
    pub pending: Vec<PendingPairing>,
    /// An administrator has chosen where backups are kept.
    pub backups_ready: bool,
}
}

api_type! {
/// `GET /api/v1/ai`: the server's AI as paired computers and apps see it.
pub struct AiStatus {
    /// The inference service answers.
    pub available: bool,
    pub models: Vec<String>,
}
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn additions_of_a_newer_server_are_left_out() {
        let device: Device = serde_json::from_value(json!({
            "id": "d1", "name": "laptop", "account": "anna", "pairedAt": 1, "lastSeen": 1,
            "features": ["files", "calendars", "ai"], "backupBytes": 0, "cleanupUntil": 0,
            "quotaBytes": 0, "aiRequestsToday": 0, "colour": "green",
        }))
        .unwrap();
        assert_eq!(device.features, [DeviceFeature::Files, DeviceFeature::Ai]);
        let share = |name: &str, layout: &str, health: &str| {
            json!({
                "share": name, "displayName": name, "poolKind": "smart", "level": "protected",
                "layout": layout, "failuresTolerated": 1, "health": health, "access": "editable",
                "previousVersions": false, "backupConfigured": false, "encrypted": true,
            })
        };
        let reply: DeviceSharesResponse = serde_json::from_value(json!({"shares": [
            share("photos", "smartTriple", "healthy"),
            share("films", "smartSafe", "resting"),
        ]}))
        .unwrap();
        assert_eq!(reply.shares.len(), 1);
        assert_eq!(reply.shares[0].layout, ShareLayoutKind::Unknown);
    }
}
