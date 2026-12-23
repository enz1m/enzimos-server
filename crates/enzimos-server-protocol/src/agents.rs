//! AI agents people connected to the server, and what each may do.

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
/// How much of the server an agent may see and change. Each level includes
/// the ones before it.
#[derive(Copy, PartialOrd, Ord)]
pub enum AgentLevel {
    None,
    Look,
    Everyday,
    Manage,
}
}

api_type! {
/// What an agent may do. The two parts are independent: neither includes
/// anything of the other.
#[derive(Copy)]
pub struct AgentAccess {
    pub level: AgentLevel,
    /// Make, use and delete throwaway machines of its own.
    pub sandboxes: bool,
}
}

api_type! {
pub struct AgentConnection {
    pub id: String,
    /// The name the agent gave itself. Nobody checked it.
    pub name: String,
    /// The administrator it acts for.
    pub account: String,
    /// It acts for whoever is asking.
    pub mine: bool,
    pub access: AgentAccess,
    #[ts(type = "number")]
    pub expires_at: i64,
    #[ts(type = "number | null")]
    pub last_used: Option<i64>,
    pub last_address: Option<String>,
}
}

api_type! {
/// `GET /api/v1/agents`.
pub struct AgentOverview {
    pub enabled: bool,
    /// The address to add to an agent.
    pub address: String,
    /// The levels this server has tools for.
    pub levels: Vec<AgentLevel>,
    /// This server can give agents sandboxes.
    pub sandboxes: bool,
    pub connections: Vec<AgentConnection>,
}
}

/// `PUT /api/v1/agents/enabled`. Turning it on needs the password.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AgentSwitch {
    pub enabled: bool,
    #[ts(optional)]
    #[serde(default)]
    pub password: Option<String>,
}

api_type! {
/// `POST /api/v1/agents/ask`: the query the agent opened the page with.
pub struct AgentAsk {
    pub query: String,
}
}

api_type! {
/// Who asks to connect.
pub struct AgentAsker {
    pub name: String,
    /// Where the browser goes when the person says no.
    pub decline: String,
    pub levels: Vec<AgentLevel>,
    pub sandboxes: bool,
}
}

/// `POST /api/v1/agents/connect`: the person's answer.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AgentAllow {
    pub query: String,
    pub access: AgentAccess,
    pub days: u16,
    pub password: String,
}

api_type! {
pub struct AgentAllowed {
    /// Where the browser goes to hand the agent its code.
    pub redirect: String,
}
}

/// `PUT /api/v1/agents/connections/{id}`. Allowing more or longer needs the
/// password.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AgentChange {
    pub access: AgentAccess,
    /// Ends this many days from now; unchanged when absent.
    #[ts(optional)]
    #[serde(default)]
    pub days: Option<u16>,
    #[ts(optional)]
    #[serde(default)]
    pub password: Option<String>,
}
