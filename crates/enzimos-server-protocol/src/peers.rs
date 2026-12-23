//! Linked servers: several enzimOS Servers shown on one dashboard.
//!
//! An administrator links two servers once. Each pairs with the other as a
//! device with the `peer` feature, so each holds the other's certificate
//! authority and a device certificate from it. Either server's dashboard then
//! shows how every linked server is doing.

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
/// `POST /api/v1/peers/join`: sign in to the other server as one of its
/// administrators. It then shows a code.
pub struct PeerJoinStart {
    /// The other server's name or address, with an optional port.
    pub address: String,
    // Independently checked on the target server console.
    pub ca_fingerprint: String,
    pub name: String,
    pub password: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_code: Option<String>,
}
}

api_type! {
/// The other server is showing a code.
pub struct PeerJoinStarted {
    pub join_id: String,
    /// The other server's host name.
    pub server: String,
    /// Unix seconds.
    #[ts(type = "number")]
    pub expires_at: i64,
}
}

api_type! {
/// `POST /api/v1/peers/join/{id}`: the code the other server shows.
pub struct PeerJoinFinish {
    pub code: String,
}
}

api_type! {
/// `POST /api/v1/peer/link-back` on the device port, from a server that has
/// just paired with this one: pair with it in turn, using a code it made for
/// this purpose. The request comes over this server's own device
/// certificate, so the code reaches only the server that was just paired.
pub struct PeerLinkBack {
    /// Where to reach the calling server.
    pub host: String,
    #[ts(type = "number")]
    pub port: u16,
    pub pairing_id: String,
    pub ca_fingerprint: String,
    pub code: String,
}
}

api_type! {
/// One pool on a linked server.
pub struct PeerPool {
    pub name: String,
    /// `ONLINE`, `DEGRADED` and so on, as the pool reports it.
    pub health: String,
    #[ts(type = "number | null")]
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[ts(type = "number | null")]
    #[serde(default)]
    pub used_bytes: Option<u64>,
}
}

/// How a server is doing, at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum PeerCondition {
    Good,
    /// Something wants a look: a degraded pool, a failing disk, an app that
    /// stopped.
    Attention,
}

api_type! {
/// `GET /api/v1/peer/summary` on the device port: what a linked server's
/// dashboard shows about this one.
pub struct PeerSummary {
    pub name: String,
    pub version: String,
    #[ts(type = "number")]
    pub uptime_seconds: u64,
    pub condition: PeerCondition,
    /// Why the condition is not good, one short line each.
    pub attention: Vec<String>,
    pub pools: Vec<PeerPool>,
    /// True while a storage change is running so empty `pools` does not mean none exist.
    #[serde(default)]
    pub pools_busy: bool,
    pub apps_installed: u32,
    pub apps_running: u32,
    pub devices: u32,
    /// Whole percent.
    pub cpu_percent: u32,
    #[ts(type = "number")]
    pub memory_total_bytes: u64,
    #[ts(type = "number")]
    pub memory_available_bytes: u64,
}
}

/// Whether a linked server answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum PeerState {
    Online,
    /// It did not answer.
    Unreachable,
    /// It no longer accepts this server: it was unlinked there.
    Unlinked,
    /// This server needs an update before the two work together again.
    UpdateThis,
    /// The other server needs an update first.
    UpdateOther,
}

api_type! {
/// A linked server.
pub struct Peer {
    pub id: String,
    pub name: String,
    /// Where this server reaches it.
    pub host: String,
    #[ts(type = "number")]
    pub port: u16,
    /// Unix seconds.
    #[ts(type = "number")]
    pub linked_at: i64,
    /// The administrator who linked it.
    pub linked_by: String,
    /// When it last answered, Unix seconds; 0 before it ever did.
    #[ts(type = "number")]
    pub last_seen: i64,
    pub state: PeerState,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<PeerSummary>,
}
}

api_type! {
/// `GET /api/v1/peers`: this server and the servers linked to it.
pub struct PeerList {
    pub this: PeerSummary,
    pub peers: Vec<Peer>,
}
}

api_type! {
/// A server announcing itself on the local network.
pub struct NearbyServer {
    pub name: String,
    pub host: String,
    #[ts(type = "number")]
    pub port: u16,
    /// Already linked, or this server itself.
    pub linked: bool,
}
}
