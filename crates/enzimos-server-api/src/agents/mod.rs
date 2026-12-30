//! AI agents: who is connected, for whom and with what access. People decide that here, signed in
//! with the server password; agents themselves only reach [`oauth`] and [`mcp`].

mod assistant;
mod decide;
mod help;
mod look;
mod mcp;
mod oauth;
mod sandboxes;
mod work;

pub(crate) use assistant::{Answers, SCHEMA as ASSISTANT_SCHEMA, resume as resume_cards};
pub(crate) use work::Jobs;

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{
    AgentAccess, AgentChange, AgentConnection, AgentLevel, AgentOverview, AgentSwitch, Role,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

use crate::auth::{Admin, Client, LocalAdmin, audit, confirm_password};
use crate::error::{Error, Result};
use crate::sandboxes::AVAILABLE as SANDBOXES;
use crate::store::AccountRow;
use crate::{AppState, store};

pub(crate) const SCHEMA: &str = "
CREATE TABLE agent_connections (
 id TEXT PRIMARY KEY,
 owner INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
 client BLOB NOT NULL,
 name TEXT NOT NULL,
 level TEXT NOT NULL CHECK(level IN ('none','look','everyday','manage')),
 sandboxes INTEGER NOT NULL,
 password BLOB NOT NULL,
 expires INTEGER NOT NULL,
 last_used INTEGER,
 last_address TEXT,
 CHECK(level <> 'none' OR sandboxes)
);
CREATE TABLE agent_tokens (
 connection TEXT NOT NULL REFERENCES agent_connections(id) ON DELETE CASCADE,
 number INTEGER NOT NULL,
 access BLOB NOT NULL UNIQUE,
 refresh BLOB NOT NULL UNIQUE,
 expires INTEGER NOT NULL,
 used INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(connection, number)
);
CREATE TABLE agent_codes (
 digest BLOB PRIMARY KEY,
 session BLOB NOT NULL REFERENCES sessions(token_hash) ON DELETE CASCADE,
 owner INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
 client BLOB NOT NULL,
 name TEXT NOT NULL,
 redirect TEXT NOT NULL,
 challenge TEXT NOT NULL,
 resource TEXT NOT NULL,
 level TEXT NOT NULL,
 sandboxes INTEGER NOT NULL,
 password BLOB NOT NULL,
 days INTEGER NOT NULL,
 expires INTEGER NOT NULL
);
";

/// Changes under way, so that they still belong to their agent after a restart.
pub(crate) const CHANGES_SCHEMA: &str = "
CREATE TABLE agent_changes (
 operation TEXT PRIMARY KEY,
 connection TEXT NOT NULL,
 actor TEXT NOT NULL,
 agent TEXT NOT NULL,
 action TEXT NOT NULL,
 detail TEXT NOT NULL,
 client TEXT NOT NULL
);
";

const ENABLED: &str = "agents-enabled";

/// The levels people can choose: those with tools of their own.
const OFFERED: &[AgentLevel] = &[AgentLevel::Look];
const DAY: i64 = 24 * 60 * 60;
const LIFETIMES: [u16; 4] = [7, 30, 90, 365];
const CONNECTIONS_PER_ACCOUNT: i64 = 32;

pub(crate) use sandboxes::follow as follow_sandboxes;
pub(crate) use work::resume;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(assistant::routes())
        .route("/agents", get(overview))
        .route("/agents/enabled", put(switch))
        .route("/agents/ask", post(oauth::ask))
        .route("/agents/connect", post(oauth::connect))
        .route("/agents/connections/{id}", put(change).delete(disconnect))
}

pub(crate) fn protocol_routes(state: &AppState) -> Router<AppState> {
    oauth::routes()
        .merge(mcp::routes(state))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            oauth::guard,
        ))
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Ends every agent of `owner` for good. Whatever takes rights away from an
/// account calls this in the same transaction: the check at each call alone
/// would let old agents back in once the account gets its rights back.
pub(crate) fn end_access(conn: &Connection, owner: i64) -> Result<()> {
    conn.execute("DELETE FROM agent_codes WHERE owner = ?1", [owner])?;
    conn.execute("DELETE FROM agent_connections WHERE owner = ?1", [owner])?;
    sandboxes::ended();
    Ok(())
}

/// What the connected agents are called, by the IDs of their connections.
pub(crate) fn names(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT id, name FROM agent_connections")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn enabled(conn: &Connection) -> Result<bool> {
    Ok(store::setting(conn, ENABLED)?.is_some())
}

/// Whether `account` may still have agents, connected when its password had
/// the digest `password`.
fn in_good_standing(account: &AccountRow, password: &[u8]) -> bool {
    !account.disabled
        && account.role == Role::Admin
        && sha256(account.password_hash.as_bytes())[..] == *password
}

const LEVELS: [(&str, AgentLevel); 4] = [
    ("none", AgentLevel::None),
    ("look", AgentLevel::Look),
    ("everyday", AgentLevel::Everyday),
    ("manage", AgentLevel::Manage),
];

fn level_name(level: AgentLevel) -> &'static str {
    LEVELS[level as usize].0
}

fn level_named(name: &str) -> Option<AgentLevel> {
    let found = LEVELS.iter().find(|(n, _)| *n == name);
    found.map(|(_, level)| *level)
}

fn access_from(row: &Row<'_>) -> rusqlite::Result<AgentAccess> {
    let name: String = row.get("level")?;
    Ok(AgentAccess {
        level: level_named(&name).unwrap_or(AgentLevel::None),
        sandboxes: row.get("sandboxes")?,
    })
}

fn check_access(access: AgentAccess) -> Result<()> {
    if access.sandboxes && !SANDBOXES {
        return Err(Error::bad_request(
            "sandboxes-unavailable",
            "This server has no sandboxes.",
        ));
    }
    // Nobody can agree to tools that don't exist yet.
    if access.level != AgentLevel::None && !OFFERED.contains(&access.level) {
        return Err(Error::bad_request(
            "request-invalid",
            "This server doesn't offer that.",
        ));
    }
    if access.level == AgentLevel::None && !access.sandboxes {
        return Err(Error::bad_request(
            "request-invalid",
            "Choose what the agent may do.",
        ));
    }
    Ok(())
}

fn check_days(days: u16) -> Result<i64> {
    if !LIFETIMES.contains(&days) {
        return Err(Error::bad_request("request-invalid", "Choose an end date."));
    }
    Ok(i64::from(days) * DAY)
}

async fn overview(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
) -> Result<Json<AgentOverview>> {
    let now = state.now();
    let me = signed_in.account.id;
    let (enabled, connections) = state
        .store
        .run(move |conn| {
            conn.execute("DELETE FROM agent_connections WHERE expires <= ?1", [now])?;
            let mut stmt = conn.prepare(
                "SELECT c.*, a.name AS account FROM agent_connections c
                 JOIN accounts a ON a.id = c.owner ORDER BY c.rowid DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(AgentConnection {
                    id: r.get("id")?,
                    name: r.get("name")?,
                    account: r.get("account")?,
                    mine: r.get::<_, i64>("owner")? == me,
                    access: access_from(r)?,
                    expires_at: r.get("expires")?,
                    last_used: r.get("last_used")?,
                    last_address: r.get("last_address")?,
                })
            })?;
            Ok((enabled(conn)?, rows.collect::<rusqlite::Result<_>>()?))
        })
        .await?;
    Ok(Json(AgentOverview {
        enabled,
        address: format!("https://{}/mcp", state.reach().0),
        levels: OFFERED.to_vec(),
        sandboxes: SANDBOXES,
        connections,
    }))
}

async fn switch(
    State(state): State<AppState>,
    LocalAdmin(signed_in): LocalAdmin,
    Client(client): Client,
    Json(req): Json<AgentSwitch>,
) -> Result<StatusCode> {
    if req.enabled {
        let password = req.password.unwrap_or_default();
        confirm_password(&state, &signed_in, &client, password).await?;
    }
    state
        .store
        .run(move |conn| {
            conn.execute("DELETE FROM agent_codes", [])?;
            // Turning it on again must not bring anyone back.
            conn.execute("DELETE FROM agent_connections", [])?;
            store::set_setting(conn, ENABLED, req.enabled.then_some("1"))
        })
        .await?;
    sandboxes::ended();
    let action = if req.enabled {
        "agents-turn-on"
    } else {
        "agents-turn-off"
    };
    audit(&state, Some(signed_in.account.name), action, client, "ok").await;
    Ok(StatusCode::NO_CONTENT)
}

fn not_connected() -> Error {
    Error::new(
        StatusCode::NOT_FOUND,
        "not-found",
        "This agent is no longer connected.",
    )
}

async fn change(
    State(state): State<AppState>,
    LocalAdmin(signed_in): LocalAdmin,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<AgentChange>,
) -> Result<StatusCode> {
    check_access(req.access)?;
    let now = state.now();
    let ends = req.days.map(check_days).transpose()?.map(|d| now + d);
    let (lookup, owner) = (id.clone(), signed_in.account.id);
    let (had, ended, name) = state
        .store
        .run(move |conn| {
            conn.query_row(
                "SELECT level, sandboxes, expires, name FROM agent_connections
                 WHERE id = ?1 AND owner = ?2 AND expires > ?3",
                params![lookup, owner, now],
                |r| {
                    Ok((
                        access_from(r)?,
                        r.get::<_, i64>("expires")?,
                        r.get::<_, String>("name")?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(not_connected)
        })
        .await?;
    let actor = signed_in.account.name.clone();
    let wider = req.access.level > had.level
        || (req.access.sandboxes && !had.sandboxes)
        || ends.is_some_and(|at| at > ended);
    if wider {
        let password = req.password.unwrap_or_default();
        confirm_password(&state, &signed_in, &client, password).await?;
    }
    state
        .store
        .run(move |conn| {
            // Only from what was compared above, so that two changes at once
            // can't widen access without the password.
            let changed = conn.execute(
                "UPDATE agent_connections SET level = ?1, sandboxes = ?2, expires = ?3
                 WHERE id = ?4 AND owner = ?5 AND level = ?6 AND sandboxes = ?7 AND expires = ?8",
                params![
                    level_name(req.access.level),
                    req.access.sandboxes,
                    ends.unwrap_or(ended),
                    id,
                    owner,
                    level_name(had.level),
                    had.sandboxes,
                    ended
                ],
            )?;
            if changed == 0 {
                return Err(not_connected());
            }
            store::audit_agent(conn, now, &actor, &name, "agent-change", &client)
        })
        .await?;
    sandboxes::ended();
    Ok(StatusCode::NO_CONTENT)
}

/// Any administrator may end any agent's access.
async fn disconnect(
    State(state): State<AppState>,
    LocalAdmin(signed_in): LocalAdmin,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let (now, actor) = (state.now(), signed_in.account.name);
    state
        .store
        .run(move |conn| {
            let name: String = conn
                .query_row(
                    "DELETE FROM agent_connections WHERE id = ?1 RETURNING name",
                    [id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(not_connected)?;
            store::audit_agent(conn, now, &actor, &name, "agent-disconnect", &client)
        })
        .await?;
    sandboxes::ended();
    Ok(StatusCode::NO_CONTENT)
}
