//! Notification agents: email, ntfy, Gotify, Pushover, Discord, Telegram,
//! Slack and webhooks. Each notification the server records goes to every
//! enabled agent that takes its event and level, besides the dashboard and
//! paired desktops. A daily summary goes to agents that take `summary`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::outbound::{choose_outbound_ip, is_allowed_outbound_ip};
use enzimos_server_protocol::{
    AGENT_KINDS, AgentRequest, AlertSettings, EVENTS, Notification, NotificationAgent,
    NotificationLevel,
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use url::{Host, Url};

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::seal::Sealer;

/// Agent secrets are encrypted at rest with `AppState.sealer` (XChaCha20-Poly1305),
/// whose 32-byte key lives in the service's private `0600` file
/// `/var/lib/enzimos-server-api/share-key` alongside the SQLite database.
pub const SCHEMA: &str = "
CREATE TABLE notification_agents (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    allow_local_network INTEGER NOT NULL DEFAULT 0,
    min_level TEXT NOT NULL,
    events TEXT NOT NULL,
    config TEXT NOT NULL,
    sealed_secrets BLOB NOT NULL DEFAULT X'',
    last_error TEXT
);
";

const TEST_RATE_WINDOW: Duration = Duration::from_secs(60);
const TEST_RATE_MAX: usize = 5;
const DISPATCH_RATE_WINDOW: Duration = Duration::from_secs(60);
const DISPATCH_RATE_MAX: usize = 20;

static TEST_LIMITER: LazyLock<Mutex<HashMap<i64, Vec<Instant>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DISPATCH_LIMITER: LazyLock<Mutex<HashMap<i64, Vec<Instant>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DISPATCH_SEMAPHORE: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(4));

fn check_rate_limit(
    map: &Mutex<HashMap<i64, Vec<Instant>>>,
    id: i64,
    window: Duration,
    max: usize,
    now: Instant,
) -> std::result::Result<(), u64> {
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, v| {
        v.retain(|t| now.saturating_duration_since(*t) < window);
        !v.is_empty()
    });
    let hits = guard.entry(id).or_default();
    if hits.len() >= max {
        let oldest = hits[0];
        let wait = window
            .saturating_sub(now.saturating_duration_since(oldest))
            .as_secs()
            .max(1);
        return Err(wait);
    }
    hits.push(now);
    Ok(())
}

/// Agent kinds that can legitimately target self-hosted LAN hosts when the
/// administrator explicitly opts in via `allow_local_network`.
pub fn supports_local_network(kind: &str) -> bool {
    matches!(kind, "ntfy" | "gotify" | "webhook" | "smtp")
}

const SUMMARY_HOUR: &str = "alerts_summary_hour";
const SUMMARY_SENT: &str = "alerts_summary_sent";

/// Settings that are secrets, per kind: stored, never sent back.
fn secrets(kind: &str) -> &'static [&'static str] {
    match kind {
        "smtp" => &["password"],
        "ntfy" | "gotify" => &["token"],
        "pushover" => &["token", "user"],
        "discord" | "slack" => &["url"],
        "telegram" => &["token"],
        "webhook" => &["secret"],
        _ => &[],
    }
}

/// Settings that say where a kind sends: a stored secret goes only where it
/// was entered for. Changing any of these needs the secrets again.
fn destination(kind: &str) -> &'static [&'static str] {
    match kind {
        "smtp" => &["host", "port", "security", "user"],
        "ntfy" | "gotify" => &["server"],
        "webhook" => &["url"],
        "telegram" => &["chat"],
        _ => &[],
    }
}

/// A destination setting as compared: only what is case-blind by nature
/// changes case (a URL's scheme and host, a host name); a path, a user or a
/// chat keeps its case, since `/Team` and `/team` can be different tenants.
fn normalized(key: &str, v: Option<&Value>) -> String {
    let v = v.and_then(Value::as_str).unwrap_or_default().trim();
    if key == "host" {
        return v.to_ascii_lowercase();
    }
    let Some((scheme, rest)) = v.split_once("://") else {
        return v.to_owned();
    };
    let (authority, path) = rest
        .find(['/', '?', '#'])
        .map_or((rest, ""), |i| rest.split_at(i));
    let (user, host) = authority
        .rsplit_once('@')
        .map_or(("", authority), |(u, h)| (u, h));
    let path = path.strip_suffix('/').unwrap_or(path);
    format!(
        "{}://{}{}{}{path}",
        scheme.to_ascii_lowercase(),
        user,
        if user.is_empty() { "" } else { "@" },
        host.to_ascii_lowercase()
    )
}

/// An error's text without any of the agent's secret values.
fn without_secrets(agent: &Stored, text: &str) -> String {
    let mut out = text.to_owned();
    for key in secrets(&agent.kind) {
        if let Some(value) = agent.text(key).filter(|v| v.len() >= 3) {
            out = out.replace(value, "[hidden]");
            let encoded: String = value
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            out = out.replace(&encoded, "[hidden]");
        }
    }
    out
}

/// Settings each kind needs.
fn required(kind: &str) -> &'static [&'static str] {
    match kind {
        "smtp" => &["host", "from", "to"],
        "ntfy" => &["server", "topic"],
        "gotify" => &["server", "token"],
        "pushover" => &["token", "user"],
        "discord" | "slack" => &["url"],
        "telegram" => &["token", "chat"],
        "webhook" => &["url"],
        _ => &[],
    }
}

fn rank(level: NotificationLevel) -> u8 {
    match level {
        NotificationLevel::Info | NotificationLevel::Success => 0,
        NotificationLevel::Warning => 1,
        NotificationLevel::Error => 2,
    }
}

fn level_name(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::Info => "info",
        NotificationLevel::Success => "success",
        NotificationLevel::Warning => "warning",
        NotificationLevel::Error => "error",
    }
}

fn parse_level(text: &str) -> NotificationLevel {
    serde_json::from_value(Value::String(text.into())).unwrap_or(NotificationLevel::Warning)
}

/// A stored agent, with its secrets decrypted in memory.
#[derive(Debug, Clone)]
struct Stored {
    id: i64,
    name: String,
    kind: String,
    enabled: bool,
    allow_local_network: bool,
    min_level: NotificationLevel,
    events: Vec<String>,
    config: Map<String, Value>,
    last_error: Option<String>,
}

impl Stored {
    fn view(&self) -> NotificationAgent {
        let hidden = secrets(&self.kind);
        NotificationAgent {
            id: self.id,
            name: self.name.clone(),
            kind: self.kind.clone(),
            enabled: self.enabled,
            allow_local_network: self.allow_local_network,
            min_level: self.min_level,
            events: self.events.clone(),
            config: self
                .config
                .iter()
                .filter(|(k, _)| !hidden.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            secrets_set: hidden
                .iter()
                .filter(|k| self.text(k).is_some())
                .map(|k| (*k).to_owned())
                .collect(),
            last_error: self.last_error.clone(),
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.config
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    fn takes(&self, event: &str, level: NotificationLevel) -> bool {
        self.enabled
            && self.events.iter().any(|e| e == event)
            && (event == "summary" || rank(level) >= rank(self.min_level))
    }
}

/// Splits an agent's config map into non-secret JSON and sealed secret bytes
/// using `sealer` (XChaCha20-Poly1305).
pub fn split_and_seal_config(
    kind: &str,
    full: &Map<String, Value>,
    sealer: &Sealer,
) -> (String, Vec<u8>) {
    let hidden = secrets(kind);
    let mut public = Map::new();
    let mut secret_map = Map::new();
    for (k, v) in full {
        if hidden.contains(&k.as_str()) {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                secret_map.insert(k.clone(), Value::String(s.to_owned()));
            }
        } else {
            public.insert(k.clone(), v.clone());
        }
    }
    let public_json = serde_json::to_string(&public).expect("json");
    let sealed = if secret_map.is_empty() {
        Vec::new()
    } else {
        let plain = serde_json::to_vec(&secret_map).expect("json");
        sealer.seal(&plain)
    };
    (public_json, sealed)
}

fn decode_row(r: &rusqlite::Row<'_>, sealer: &Sealer) -> Result<Stored> {
    let id: i64 = r.get(0)?;
    let name: String = r.get(1)?;
    let kind: String = r.get(2)?;
    let enabled = r.get::<_, i64>(3)? != 0;
    let allow_local_network = r.get::<_, i64>(4)? != 0;
    let min_level = parse_level(&r.get::<_, String>(5)?);
    let events: String = r.get(6)?;
    let config_str: String = r.get(7)?;
    let sealed: Vec<u8> = r.get(8)?;
    let last_error: Option<String> = r.get(9)?;
    let mut config: Map<String, Value> = serde_json::from_str(&config_str).unwrap_or_default();
    if !sealed.is_empty() {
        let plain = sealer.open_sealed(&sealed).ok_or_else(|| {
            Error::internal(format!("notification agent {id} secrets failed to decrypt"))
        })?;
        let secret_map: Map<String, Value> = serde_json::from_slice(&plain).map_err(|_| {
            Error::internal(format!("notification agent {id} secrets are corrupted"))
        })?;
        for (k, v) in secret_map {
            config.insert(k, v);
        }
    }
    Ok(Stored {
        id,
        name,
        kind,
        enabled,
        allow_local_network,
        min_level,
        events: serde_json::from_str(&events).unwrap_or_default(),
        config,
        last_error,
    })
}

const COLUMNS: &str = "id, name, kind, enabled, allow_local_network, min_level, events, config, sealed_secrets, last_error";

fn all(conn: &Connection, sealer: &Sealer) -> Result<Vec<Stored>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM notification_agents ORDER BY id"
    ))?;
    let mut rows = statement.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(decode_row(r, sealer)?);
    }
    Ok(out)
}

fn one(conn: &Connection, id: i64, sealer: &Sealer) -> Result<Option<Stored>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM notification_agents WHERE id = ?1"
    ))?;
    let mut rows = statement.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(decode_row(r, sealer)?)),
        None => Ok(None),
    }
}

fn save(conn: &Connection, agent: &Stored, sealer: &Sealer) -> Result<i64> {
    let events = serde_json::to_string(&agent.events).expect("json");
    let (config, sealed_secrets) = split_and_seal_config(&agent.kind, &agent.config, sealer);
    let level = level_name(agent.min_level);
    if agent.id == 0 {
        conn.execute(
            "INSERT INTO notification_agents (name, kind, enabled, allow_local_network, min_level, events, config, sealed_secrets) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                agent.name,
                agent.kind,
                agent.enabled as i64,
                agent.allow_local_network as i64,
                level,
                events,
                config,
                sealed_secrets
            ],
        )?;
        Ok(conn.last_insert_rowid())
    } else {
        conn.execute(
            "UPDATE notification_agents SET name = ?2, enabled = ?3, allow_local_network = ?4, min_level = ?5, events = ?6, config = ?7, sealed_secrets = ?8, last_error = NULL WHERE id = ?1",
            params![
                agent.id,
                agent.name,
                agent.enabled as i64,
                agent.allow_local_network as i64,
                level,
                events,
                config,
                sealed_secrets
            ],
        )?;
        Ok(agent.id)
    }
}

fn record_result(conn: &Connection, id: i64, error: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE notification_agents SET last_error = ?2 WHERE id = ?1",
        params![id, error],
    )?;
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/alerts/agents", get(list).post(create))
        .route("/alerts/agents/{id}", put(update).delete(remove))
        .route("/alerts/agents/{id}/test", post(test))
        .route("/alerts/settings", get(read_settings).put(write_settings))
}

async fn list(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<Vec<NotificationAgent>>> {
    let sealer = state.sealer.clone();
    let agents = state.store.run(move |c| all(c, &sealer)).await?;
    Ok(Json(agents.iter().map(Stored::view).collect()))
}

/// Checks a request and merges it over the stored agent: an empty secret
/// keeps the stored one.
fn merge(req: AgentRequest, old: Option<Stored>) -> Result<Stored> {
    let bad = |what: String| Error::bad_request("request-invalid", what);
    if !AGENT_KINDS.contains(&req.kind.as_str()) {
        return Err(bad(format!("unknown agent kind {}", req.kind)));
    }
    if old.as_ref().is_some_and(|o| o.kind != req.kind) {
        return Err(bad("an agent's kind can't change".into()));
    }
    if req.allow_local_network && !supports_local_network(&req.kind) {
        return Err(bad(format!(
            "{} cannot use local network delivery",
            req.kind
        )));
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(bad("a name of up to 60 characters".into()));
    }
    if let Some(e) = req.events.iter().find(|e| !EVENTS.contains(&e.as_str())) {
        return Err(bad(format!("unknown event {e}")));
    }
    let mut config = old.as_ref().map(|o| o.config.clone()).unwrap_or_default();
    // A new destination doesn't inherit the old one's secrets.
    let moved = old.as_ref().is_some_and(|o| {
        destination(&req.kind).iter().any(|k| {
            req.config.contains_key(*k)
                && normalized(k, o.config.get(*k)) != normalized(k, req.config.get(*k))
        })
    });
    if moved {
        for key in secrets(&req.kind) {
            config.remove(*key);
        }
    }
    for key in req.clear.iter().flatten() {
        if secrets(&req.kind).contains(&key.as_str()) {
            config.remove(key);
        }
    }
    for (key, value) in req.config {
        let Some(text) = value.as_str() else {
            return Err(bad(format!("{key} is text")));
        };
        if text.len() > 2048 {
            return Err(bad(format!("{key} is too long")));
        }
        if secrets(&req.kind).contains(&key.as_str()) && text.is_empty() {
            continue;
        }
        config.insert(key, Value::String(text.trim().to_owned()));
    }
    let agent = Stored {
        id: old.as_ref().map_or(0, |o| o.id),
        name: name.to_owned(),
        kind: req.kind,
        enabled: req.enabled,
        allow_local_network: req.allow_local_network,
        min_level: req.min_level,
        events: req.events,
        config,
        last_error: None,
    };
    for key in required(&agent.kind) {
        if agent.text(key).is_none() {
            return Err(bad(if moved && secrets(&agent.kind).contains(key) {
                format!("{key} is needed again for the new destination")
            } else {
                format!("{key} is needed")
            }));
        }
    }
    if moved
        && agent.kind == "smtp"
        && agent.text("user").is_some()
        && agent.text("password").is_none()
    {
        return Err(bad(
            "password is needed again for the new destination".into()
        ));
    }
    // The message must be buildable: addresses parse, URLs pass SSRF policy.
    build(&agent, &Message::test("check"))?;
    Ok(agent)
}

async fn create(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(req): Json<AgentRequest>,
) -> Result<(StatusCode, Json<NotificationAgent>)> {
    let agent = merge(req, None)?;
    let sealer = state.sealer.clone();
    let saved = state
        .store
        .run(move |conn| {
            let id = save(conn, &agent, &sealer)?;
            one(conn, id, &sealer)
        })
        .await?
        .ok_or_else(|| Error::internal("agent vanished"))?;
    audit(
        &state,
        Some(admin.account.name),
        "alerts-agent-add",
        client,
        "ok",
    )
    .await;
    Ok((StatusCode::CREATED, Json(saved.view())))
}

async fn update(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Path(id): Path<i64>,
    Json(req): Json<AgentRequest>,
) -> Result<Json<NotificationAgent>> {
    let sealer = state.sealer.clone();
    let old = state
        .store
        .run(move |conn| one(conn, id, &sealer))
        .await?
        .ok_or_else(not_found)?;
    let agent = merge(req, Some(old))?;
    let sealer = state.sealer.clone();
    let saved = state
        .store
        .run(move |conn| {
            save(conn, &agent, &sealer)?;
            one(conn, id, &sealer)
        })
        .await?
        .ok_or_else(not_found)?;
    audit(
        &state,
        Some(admin.account.name),
        "alerts-agent-change",
        client,
        "ok",
    )
    .await;
    Ok(Json(saved.view()))
}

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not-found", "no such agent")
}

async fn remove(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let gone = state
        .store
        .run(move |conn| {
            Ok(conn.execute("DELETE FROM notification_agents WHERE id = ?1", [id])? > 0)
        })
        .await?;
    if !gone {
        return Err(not_found());
    }
    audit(
        &state,
        Some(admin.account.name),
        "alerts-agent-remove",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/alerts/agents/{id}/test`: sends a test message now and
/// reports what the service answered. Rate-limited per existing agent.
async fn test(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Path(id): Path<i64>,
) -> Result<Json<Value>> {
    let sealer = state.sealer.clone();
    let agent = state
        .store
        .run(move |conn| one(conn, id, &sealer))
        .await?
        .ok_or_else(not_found)?;
    if let Err(wait) = check_rate_limit(
        &TEST_LIMITER,
        id,
        TEST_RATE_WINDOW,
        TEST_RATE_MAX,
        Instant::now(),
    ) {
        return Err(Error::too_many(wait));
    }
    let message = Message::test(&crate::hostname());
    let result = deliver(agent.clone(), message).await;
    let error = result.as_ref().err().cloned();
    state
        .store
        .run(move |conn| record_result(conn, id, error.as_deref()))
        .await?;
    audit(
        &state,
        Some(admin.account.name),
        "alerts-agent-test",
        client,
        if result.is_ok() { "ok" } else { "failed" },
    )
    .await;
    match result {
        Ok(()) => Ok(Json(json!({ "sent": true }))),
        Err(e) => Err(Error::new(StatusCode::BAD_GATEWAY, "send-failed", e)),
    }
}

async fn read_settings(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<AlertSettings>> {
    let hour = state
        .store
        .run(|conn| crate::store::setting(conn, SUMMARY_HOUR))
        .await?
        .and_then(|h| h.parse().ok());
    Ok(Json(AlertSettings { summary_hour: hour }))
}

async fn write_settings(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(settings): Json<AlertSettings>,
) -> Result<Json<AlertSettings>> {
    if settings.summary_hour.is_some_and(|h| h > 23) {
        return Err(Error::bad_request(
            "request-invalid",
            "an hour from 0 to 23",
        ));
    }
    let value = settings.summary_hour.map(|h| h.to_string());
    state
        .store
        .run(move |conn| crate::store::set_setting(conn, SUMMARY_HOUR, value.as_deref()))
        .await?;
    audit(
        &state,
        Some(admin.account.name),
        "alerts-settings-change",
        client,
        "ok",
    )
    .await;
    Ok(Json(settings))
}

/// What goes out.
#[derive(Debug, Clone)]
pub struct Message {
    pub server: String,
    pub event: String,
    pub level: NotificationLevel,
    pub title: String,
    pub body: String,
    pub at: i64,
}

impl Message {
    fn test(server: &str) -> Self {
        Self {
            server: server.to_owned(),
            event: "system".into(),
            level: NotificationLevel::Info,
            title: "Test notification".into(),
            body: format!("{server} can reach you here."),
            at: 0,
        }
    }

    fn subject(&self) -> String {
        format!("[{}] {}", self.server, self.title)
    }
}

/// A request for a service, built before anything is sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    Http {
        url: String,
        headers: Vec<(String, String)>,
        body: String,
        allow_local_network: bool,
    },
    Mail {
        host: String,
        port: u16,
        security: String,
        user: Option<String>,
        password: Option<String>,
        from: String,
        to: Vec<String>,
        subject: String,
        body: String,
        allow_local_network: bool,
    },
}

#[derive(Clone, Copy)]
enum SaasKind {
    Discord,
    Slack,
}

fn is_localhost_name(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

fn validate_http_url(
    text: &str,
    allow_local_network: bool,
    saas: Option<SaasKind>,
) -> Result<String> {
    let bad = |msg: String| Error::bad_request("request-invalid", msg);
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad(
            "address must not contain whitespace or control characters".into(),
        ));
    }
    let parsed =
        Url::parse(text).map_err(|_| bad(format!("{text} is not a valid http(s) address")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(bad(format!("{text} is not an http(s) address")));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(bad("credentials in the URL are not allowed".into()));
    }
    let host = parsed
        .host()
        .ok_or_else(|| bad("address must include a host".into()))?;
    match saas {
        Some(SaasKind::Discord) => {
            if parsed.scheme() != "https" {
                return Err(bad("Discord webhooks must use https://".into()));
            }
            let Host::Domain(domain) = host else {
                return Err(bad("Discord webhook host must be discord.com".into()));
            };
            let lower = domain.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "discord.com" | "discordapp.com" | "ptb.discord.com" | "canary.discord.com"
            ) || !parsed.path().starts_with("/api/webhooks/")
            {
                return Err(bad(
                    "Discord webhook must point to https://discord.com/api/webhooks/…".into(),
                ));
            }
        }
        Some(SaasKind::Slack) => {
            if parsed.scheme() != "https" {
                return Err(bad("Slack webhooks must use https://".into()));
            }
            let Host::Domain(domain) = host else {
                return Err(bad("Slack webhook host must be hooks.slack.com".into()));
            };
            if !domain.eq_ignore_ascii_case("hooks.slack.com")
                || !parsed.path().starts_with("/services/")
            {
                return Err(bad(
                    "Slack webhook must point to https://hooks.slack.com/services/…".into(),
                ));
            }
        }
        None => match host {
            Host::Domain(domain) => {
                if is_localhost_name(domain) {
                    return Err(bad(
                        "localhost is not allowed as a notification target".into()
                    ));
                }
            }
            Host::Ipv4(v4) => {
                if !is_allowed_outbound_ip(IpAddr::V4(v4), allow_local_network) {
                    return Err(bad(if allow_local_network {
                        "loopback, link-local and reserved addresses are not allowed".into()
                    } else {
                        "private and local network addresses require enabling local network delivery".into()
                    }));
                }
            }
            Host::Ipv6(v6) => {
                if !is_allowed_outbound_ip(IpAddr::V6(v6), allow_local_network) {
                    return Err(bad(if allow_local_network {
                        "loopback, link-local and reserved addresses are not allowed".into()
                    } else {
                        "private and local network addresses require enabling local network delivery".into()
                    }));
                }
            }
        },
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

fn validate_ntfy_topic(topic: &str) -> Result<&str> {
    if topic.is_empty()
        || topic.len() > 64
        || !topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::bad_request(
            "request-invalid",
            "ntfy topic may only use letters, digits, - and _ (up to 64 characters)",
        ));
    }
    Ok(topic)
}

fn validate_telegram_token(token: &str) -> Result<&str> {
    let Some((id, secret)) = token.split_once(':') else {
        return Err(Error::bad_request(
            "request-invalid",
            "Telegram bot token must be <id>:<token>",
        ));
    };
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_digit())
        || secret.is_empty()
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::bad_request(
            "request-invalid",
            "Telegram bot token contains invalid characters",
        ));
    }
    Ok(token)
}

fn validate_telegram_chat(chat: &str) -> Result<&str> {
    let rest = chat.strip_prefix(['-', '@']).unwrap_or(chat);
    if rest.is_empty()
        || rest.len() > 64
        || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(Error::bad_request(
            "request-invalid",
            "Telegram chat id contains invalid characters",
        ));
    }
    Ok(chat)
}

fn validate_smtp_host(host: &str, allow_local_network: bool) -> Result<&str> {
    if host.is_empty()
        || host.len() > 253
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/')
    {
        return Err(Error::bad_request("request-invalid", "invalid SMTP host"));
    }
    if is_localhost_name(host) {
        return Err(Error::bad_request(
            "request-invalid",
            "localhost is not allowed as an SMTP host",
        ));
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    match Host::parse(bare) {
        Ok(Host::Ipv4(v4)) => {
            if !is_allowed_outbound_ip(IpAddr::V4(v4), allow_local_network) {
                return Err(Error::bad_request(
                    "request-invalid",
                    if allow_local_network {
                        "loopback, link-local and reserved SMTP addresses are not allowed"
                    } else {
                        "private and local SMTP addresses require enabling local network delivery"
                    },
                ));
            }
        }
        Ok(Host::Ipv6(v6)) => {
            if !is_allowed_outbound_ip(IpAddr::V6(v6), allow_local_network) {
                return Err(Error::bad_request(
                    "request-invalid",
                    if allow_local_network {
                        "loopback, link-local and reserved SMTP addresses are not allowed"
                    } else {
                        "private and local SMTP addresses require enabling local network delivery"
                    },
                ));
            }
        }
        Ok(Host::Domain(domain)) => {
            if is_localhost_name(&domain) {
                return Err(Error::bad_request(
                    "request-invalid",
                    "localhost is not allowed as an SMTP host",
                ));
            }
        }
        Err(_) => return Err(Error::bad_request("request-invalid", "invalid SMTP host")),
    }
    Ok(host)
}

/// HTTP header values only accept visible ASCII (0x20..=0x7E); fold common
/// punctuation so ntfy titles with non-ASCII characters never fail delivery.
fn ascii_header_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{2014}' | '\u{2013}' | '\u{00b7}' => out.push('-'),
            '\u{00b0}' => out.push_str(" deg "),
            c if (' '..='~').contains(&c) => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Builds the request for one agent and one message.
fn build(agent: &Stored, m: &Message) -> Result<Outgoing> {
    let get = |k: &str| agent.text(k).unwrap_or_default().to_owned();
    let json_type = ("Content-Type".to_owned(), "application/json".to_owned());
    let urgent = rank(m.level);
    let allow_lan = agent.allow_local_network && supports_local_network(&agent.kind);
    Ok(match agent.kind.as_str() {
        "smtp" => {
            let host = validate_smtp_host(&get("host"), allow_lan)?.to_owned();
            let port_str = get("port");
            let port: u16 = if port_str.is_empty() {
                587
            } else {
                port_str
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| Error::bad_request("request-invalid", "port must be 1..65535"))?
            };
            let security = agent.text("security").unwrap_or("starttls").to_owned();
            if !matches!(security.as_str(), "starttls" | "tls" | "none") {
                return Err(Error::bad_request(
                    "request-invalid",
                    "SMTP security must be starttls, tls or none",
                ));
            }
            let to: Vec<String> = get("to").split([',', ' ']).filter(|s| !s.is_empty()).map(String::from).collect();
            for address in to.iter().chain(std::iter::once(&get("from"))) {
                address
                    .parse::<lettre::Address>()
                    .map_err(|_| Error::bad_request("request-invalid", format!("{address} is not an email address")))?;
            }
            Outgoing::Mail {
                host,
                port,
                security,
                user: agent.text("user").map(String::from),
                password: agent.text("password").map(String::from),
                from: get("from"),
                to,
                subject: m.subject(),
                body: format!("{}\n\n{}\n", m.body, m.server),
                allow_local_network: allow_lan,
            }
        }
        "ntfy" => {
            let topic = validate_ntfy_topic(&get("topic"))?.to_owned();
            let mut headers = vec![
                ("Title".to_owned(), ascii_header_value(&m.subject())),
                ("Priority".to_owned(), ["default", "high", "urgent"][urgent as usize].to_owned()),
                ("Tags".to_owned(), ["information_source", "warning", "rotating_light"][urgent as usize].to_owned()),
            ];
            if let Some(token) = agent.text("token") {
                headers.push(("Authorization".into(), format!("Bearer {token}")));
            }
            Outgoing::Http {
                url: format!("{}/{topic}", validate_http_url(&get("server"), allow_lan, None)?),
                headers,
                body: m.body.clone(),
                allow_local_network: allow_lan,
            }
        }
        "gotify" => Outgoing::Http {
            url: format!("{}/message?{}", validate_http_url(&get("server"), allow_lan, None)?, form(&[("token", &get("token"))])),
            headers: vec![json_type],
            body: json!({ "title": m.subject(), "message": m.body, "priority": ([3, 6, 9][urgent as usize]) }).to_string(),
            allow_local_network: allow_lan,
        },
        "pushover" => Outgoing::Http {
            url: "https://api.pushover.net/1/messages.json".into(),
            headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
            body: form(&[("token", &get("token")), ("user", &get("user")), ("title", &m.subject()), ("message", &m.body), ("priority", ["0", "1", "1"][urgent as usize])]),
            allow_local_network: false,
        },
        "discord" => Outgoing::Http {
            url: validate_http_url(&get("url"), false, Some(SaasKind::Discord))?,
            headers: vec![json_type],
            body: json!({ "username": m.server, "embeds": [{ "title": m.title, "description": m.body, "color": ([0x3b82f6, 0xf59e0b, 0xdc2626][urgent as usize]) }] }).to_string(),
            allow_local_network: false,
        },
        "slack" => Outgoing::Http {
            url: validate_http_url(&get("url"), false, Some(SaasKind::Slack))?,
            headers: vec![json_type],
            body: json!({ "text": format!("*{}*\n{}", m.subject(), m.body) }).to_string(),
            allow_local_network: false,
        },
        "telegram" => {
            let token = validate_telegram_token(&get("token"))?.to_owned();
            let chat = validate_telegram_chat(&get("chat"))?.to_owned();
            Outgoing::Http {
                url: format!("https://api.telegram.org/bot{token}/sendMessage"),
                headers: vec![json_type],
                body: json!({ "chat_id": chat, "text": format!("{}\n{}", m.subject(), m.body) }).to_string(),
                allow_local_network: false,
            }
        }
        "webhook" => {
            let body = json!({ "server": m.server, "event": m.event, "level": level_name(m.level), "title": m.title, "body": m.body, "at": m.at }).to_string();
            let mut headers = vec![json_type];
            if let Some(secret) = agent.text("secret") {
                let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
                mac.update(body.as_bytes());
                let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
                headers.push(("X-Enzimos-Signature".into(), format!("sha256={hex}")));
            }
            Outgoing::Http {
                url: validate_http_url(&get("url"), allow_lan, None)?,
                headers,
                body,
                allow_local_network: allow_lan,
            }
        }
        other => return Err(Error::bad_request("request-invalid", format!("unknown agent kind {other}"))),
    })
}

/// Custom `ureq` resolver that resolves the destination once, validates EVERY
/// returned IP against `enzimos_server_protocol::outbound::choose_outbound_ip`,
/// and hands `ureq` only that single pinned `SocketAddr` (defeating DNS
/// rebinding while preserving the original hostname for TLS SNI and `Host`).
#[derive(Debug)]
struct PinnedResolver {
    allow_local_network: bool,
}

impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> std::result::Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let host = uri
            .host()
            .ok_or_else(|| ureq::Error::Other("missing host".into()))?;
        let port = uri.port_u16().unwrap_or_else(|| match uri.scheme_str() {
            Some("https") => 443,
            _ => 80,
        });
        let bare = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let addrs: Vec<SocketAddr> = (bare, port)
            .to_socket_addrs()
            .map_err(ureq::Error::Io)?
            .collect();
        let ip = choose_outbound_ip(addrs.iter().map(SocketAddr::ip), self.allow_local_network)
            .map_err(|msg| ureq::Error::Other(msg.into()))?;
        let mut out = self.empty();
        out.push(SocketAddr::new(ip, port));
        Ok(out)
    }
}

/// Sends one message through one agent; the error says what went wrong.
async fn deliver(agent: Stored, message: Message) -> std::result::Result<(), String> {
    let outgoing = build(&agent, &message).map_err(|e| without_secrets(&agent, &e.message))?;
    tokio::task::spawn_blocking(move || send(outgoing))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| without_secrets(&agent, &e))
}

/// Resolves the SMTP host ONCE, validates EVERY returned IP against
/// `choose_outbound_ip`, and pins `lettre`'s dial target to that single
/// validated IP while preserving TLS SNI and certificate verification against
/// the original hostname (defeating DNS rebinding).
fn build_smtp_transport(
    host: &str,
    port: u16,
    security: &str,
    allow_local_network: bool,
    resolve: impl FnOnce(&str, u16) -> std::result::Result<Vec<SocketAddr>, String>,
) -> std::result::Result<(IpAddr, lettre::transport::smtp::SmtpTransportBuilder), String> {
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let addrs = resolve(bare, port)?;
    let pinned = choose_outbound_ip(addrs.iter().map(SocketAddr::ip), allow_local_network)
        .map_err(str::to_owned)?;
    let tls = match security {
        "tls" => Tls::Wrapper(TlsParameters::new(bare.to_owned()).map_err(|e| e.to_string())?),
        "none" => Tls::None,
        _ => Tls::Required(TlsParameters::new(bare.to_owned()).map_err(|e| e.to_string())?),
    };
    let builder = lettre::SmtpTransport::builder_dangerous(pinned.to_string())
        .port(port)
        .timeout(Some(Duration::from_secs(20)))
        .tls(tls);
    Ok((pinned, builder))
}

fn send(outgoing: Outgoing) -> std::result::Result<(), String> {
    match outgoing {
        Outgoing::Http {
            url,
            headers,
            body,
            allow_local_network,
        } => {
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(20)))
                .max_redirects(0)
                .http_status_as_error(false)
                .build();
            let agent = ureq::Agent::with_parts(
                config,
                ureq::unversioned::transport::DefaultConnector::default(),
                PinnedResolver {
                    allow_local_network,
                },
            );
            let mut request = agent.post(&url);
            for (k, v) in &headers {
                request = request.header(k, v);
            }
            let response = request.send(body.as_bytes()).map_err(|e| e.to_string())?;
            let status = response.status().as_u16();
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format!("the service answered {status}"))
            }
        }
        Outgoing::Mail {
            host,
            port,
            security,
            user,
            password,
            from,
            to,
            subject,
            body,
            allow_local_network,
        } => {
            use lettre::Transport;
            use lettre::message::header::ContentType;
            let (_pinned, mut transport) =
                build_smtp_transport(&host, port, &security, allow_local_network, |h, p| {
                    (h, p)
                        .to_socket_addrs()
                        .map(Iterator::collect)
                        .map_err(|e| format!("could not resolve SMTP host: {e}"))
                })?;
            let mut builder = lettre::Message::builder()
                .from(from.parse().map_err(|e| format!("{e}"))?)
                .subject(subject)
                .header(ContentType::TEXT_PLAIN);
            for address in &to {
                builder = builder.to(address.parse().map_err(|e| format!("{e}"))?);
            }
            let email = builder.body(body).map_err(|e| e.to_string())?;
            if let (Some(user), Some(password)) = (user, password) {
                transport = transport.credentials(
                    lettre::transport::smtp::authentication::Credentials::new(user, password),
                );
            }
            transport
                .build()
                .send(&email)
                .map(drop)
                .map_err(|e| e.to_string())
        }
    }
}

/// Sends a recorded notification to every agent that takes it, in the
/// background, with bounded concurrency and per-agent burst rate limiting.
pub fn dispatch(state: &AppState, event: &str, notification: &Notification) {
    dispatch_with_level(state, event, notification, notification.level);
}

/// Like [`dispatch`], but filters subscribing agents using `filter_level`
/// while preserving `notification.level` in the delivered payload (so a
/// resolved `Success` notice reaches channels that received the original alert).
pub fn dispatch_with_level(
    state: &AppState,
    event: &str,
    notification: &Notification,
    filter_level: NotificationLevel,
) {
    let message = Message {
        server: crate::hostname(),
        event: event.to_owned(),
        level: notification.level,
        title: notification.title.clone(),
        body: notification.body.clone(),
        at: notification.at,
    };
    let state = state.clone();
    tokio::spawn(async move {
        let sealer = state.sealer.clone();
        let Ok(agents) = state.store.run(move |c| all(c, &sealer)).await else {
            return;
        };
        for agent in agents
            .into_iter()
            .filter(|a| a.takes(&message.event, filter_level))
        {
            let id = agent.id;
            if check_rate_limit(
                &DISPATCH_LIMITER,
                id,
                DISPATCH_RATE_WINDOW,
                DISPATCH_RATE_MAX,
                Instant::now(),
            )
            .is_err()
            {
                tracing::warn!(agent = id, "notification rate-limited");
                continue;
            }
            let Ok(_permit) = DISPATCH_SEMAPHORE.acquire().await else {
                return;
            };
            let result = deliver(agent, message.clone()).await;
            if let Err(e) = &result {
                tracing::warn!(agent = id, error = %e, "notification not delivered");
            }
            let error = result.err();
            let _ = state
                .store
                .run(move |conn| record_result(conn, id, error.as_deref()))
                .await;
        }
    });
}

/// Once a minute: sends the daily summary at the chosen local hour.
pub fn spawn_summary(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            let Ok((hour, sent)) = state
                .store
                .run(|conn| {
                    Ok((
                        crate::store::setting(conn, SUMMARY_HOUR)?,
                        crate::store::setting(conn, SUMMARY_SENT)?,
                    ))
                })
                .await
            else {
                continue;
            };
            let Some(hour) = hour.and_then(|h| h.parse::<i8>().ok()) else {
                continue;
            };
            let zone = state
                .system
                .query("time-zone")
                .await
                .ok()
                .and_then(|v| v["timeZone"].as_str().map(String::from))
                .unwrap_or_else(|| "UTC".into());
            let now = jiff::Timestamp::from_second(state.now()).unwrap_or_default();
            let local = now
                .in_tz(&zone)
                .unwrap_or_else(|_| now.in_tz("UTC").expect("UTC"));
            let today = local.date().to_string();
            if local.hour() < hour || sent.as_deref() == Some(today.as_str()) {
                continue;
            }
            let body = summary(&state).await;
            if crate::dashboard::notify_about(
                &state,
                "summary",
                NotificationLevel::Info,
                "Daily summary".into(),
                body,
            )
            .await
            .is_err()
            {
                continue;
            }
            let _ = state
                .store
                .run(move |conn| crate::store::set_setting(conn, SUMMARY_SENT, Some(&today)))
                .await;
        }
    });
}

/// Pools, disks, apps and the last day's warnings, in a few lines.
pub async fn summary(state: &AppState) -> String {
    let mut lines = Vec::new();
    if let Ok(storage) = state.system.query("storage").await {
        for pool in storage["pools"].as_array().into_iter().flatten() {
            let size = pool["sizeBytes"].as_f64().unwrap_or(0.0);
            let used = pool["usedBytes"].as_f64().unwrap_or(0.0);
            let percent = if size > 0.0 {
                (used / size * 100.0).round()
            } else {
                0.0
            };
            lines.push(format!(
                "Pool {}: {}, {percent}% full",
                pool["name"].as_str().unwrap_or("?"),
                pool["health"].as_str().unwrap_or("?")
            ));
        }
        let disks = storage["disks"].as_array().cloned().unwrap_or_default();
        let bad = disks
            .iter()
            .filter(|d| matches!(d["disk"]["health"].as_str(), Some("attention" | "failing")))
            .count();
        lines.push(format!(
            "Disks: {} in the server, {bad} need attention",
            disks.len()
        ));
    }
    if let Ok(apps) = state.system.query("apps").await {
        let installed = apps["installed"].as_array().cloned().unwrap_or_default();
        let running = installed
            .iter()
            .filter(|a| a["status"] == "running")
            .count();
        lines.push(format!("Apps: {running} of {} running", installed.len()));
    }
    if let Ok(vms) = state.system.query("vms").await
        && let Some(list) = vms["vms"].as_array()
        && !list.is_empty()
    {
        let running = list.iter().filter(|v| v["state"] == "running").count();
        lines.push(format!("VMs: {running} of {} running", list.len()));
    }
    if let Ok(rep) = state.system.query("replication-overview").await
        && let Some(jobs) = rep["schedules"].as_array()
        && !jobs.is_empty()
    {
        let failed = jobs
            .iter()
            .filter(|j| j["lastError"].as_str().is_some_and(|e| !e.is_empty()))
            .count();
        lines.push(format!(
            "Replication: {} schedules, {failed} with errors",
            jobs.len()
        ));
    }
    if let Ok(sp) = state.system.query("smart-pool-status").await
        && let Some(line) = summarize_smart_pools(&sp)
    {
        lines.push(line);
    }
    let since = state.now() - 86_400;
    if let Ok(recent) = state
        .store
        .run(|conn| crate::store::notifications(conn, 200))
        .await
    {
        let worth: Vec<&Notification> = recent
            .iter()
            .filter(|n| n.at >= since && rank(n.level) >= 1)
            .collect();
        if worth.is_empty() {
            lines.push("No warnings in the last day.".into());
        } else {
            lines.push(format!("{} warnings in the last day:", worth.len()));
            lines.extend(worth.iter().take(10).map(|n| format!("- {}", n.title)));
        }
    }
    lines.join("\n")
}

/// Read-only Smart pools summary line for daily alerts: pool/parity health,
/// frozen or quarantined sets, and pending jobs, with no device secrets.
fn summarize_smart_pools(status: &Value) -> Option<String> {
    let pools = status["pools"].as_array()?;
    if pools.is_empty() {
        return None;
    }
    let total = pools.len();
    let fenced_or_pending = pools
        .iter()
        .filter(|p| {
            p["job"].is_object()
                || matches!(
                    p["recordState"].as_str(),
                    Some("fenced" | "needsReplay" | "needsDecision")
                )
                || p["inventory"]["fastMirrorStatus"]
                    .as_array()
                    .is_some_and(|fms| fms.iter().any(|f| f["rebuilding"].as_bool() == Some(true)))
        })
        .count();
    let mut fm_degraded = 0usize;
    let mut fm_rebuilding = 0usize;
    let mut fm_replace_needed = 0usize;
    let mut cache_unhealthy_count = 0usize;
    let attention = pools
        .iter()
        .filter(|p| {
            let mut fm_unhealthy = false;
            if let Some(fms) = p["inventory"]["fastMirrorStatus"].as_array() {
                for f in fms {
                    let deg = f["degraded"].as_bool() == Some(true)
                        || f["mounted"].as_bool() == Some(false);
                    let reb = f["rebuilding"].as_bool() == Some(true);
                    let rep = f["nextAction"].as_str() == Some("replace-side");
                    if deg {
                        fm_degraded += 1;
                        fm_unhealthy = true;
                    }
                    if reb {
                        fm_rebuilding += 1;
                    }
                    if rep {
                        fm_replace_needed += 1;
                        fm_unhealthy = true;
                    }
                }
            }
            let mut cache_unhealthy = false;
            if let Some(caches) = p["inventory"]["cacheStatus"].as_array() {
                for c in caches {
                    if c["degraded"].as_bool() == Some(true)
                        || c["bypassed"].as_bool() == Some(true)
                        || c["fenced"].as_bool() == Some(true)
                    {
                        cache_unhealthy = true;
                        cache_unhealthy_count += 1;
                    }
                }
            }
            let inv_health_bad = p["inventory"]["health"]
                .as_str()
                .is_some_and(|h| !h.eq_ignore_ascii_case("ok"));
            let parity_health_bad = p["inventory"]["parityHealth"]
                .as_str()
                .is_some_and(|h| !h.eq_ignore_ascii_case("ok"));
            let record_bad = matches!(
                p["recordState"].as_str(),
                Some("needsDecision" | "fenced" | "needsReplay" | "locked")
            );
            record_bad
                || inv_health_bad
                || parity_health_bad
                || p["repair"].is_object()
                || p["inventory"]["degraded"].as_bool() == Some(true)
                || p["inventory"]["quarantined"].as_bool() == Some(true)
                || p["inventory"]["frozen"].as_bool() == Some(true)
                || fm_unhealthy
                || cache_unhealthy
        })
        .count();
    let mut summary = format!(
        "Smart pools: {total} enrolled, {attention} degraded/quarantined, {fenced_or_pending} with pending jobs or recovery"
    );
    if fm_degraded > 0 || fm_rebuilding > 0 || fm_replace_needed > 0 {
        summary.push_str(&format!(
            " (Fast mirrors: {fm_degraded} degraded, {fm_rebuilding} rebuilding, {fm_replace_needed} replace-needed)"
        ));
    }
    if cache_unhealthy_count > 0 {
        summary.push_str(&format!(
            " (SSD caches needing attention: {cache_unhealthy_count})"
        ));
    }
    Some(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(kind: &str, config: Value) -> Stored {
        Stored {
            id: 1,
            name: "a".into(),
            kind: kind.into(),
            enabled: true,
            allow_local_network: false,
            min_level: NotificationLevel::Warning,
            events: vec!["disks".into()],
            config: config.as_object().unwrap().clone(),
            last_error: None,
        }
    }

    fn message(level: NotificationLevel) -> Message {
        Message {
            server: "harbor".into(),
            event: "disks".into(),
            level,
            title: "Disk sdb is failing".into(),
            body: "5 bad sectors".into(),
            at: 7,
        }
    }

    #[test]
    fn ntfy_title_header_folds_non_ascii_safely() {
        assert_eq!(
            ascii_header_value("[srv] Smart pool home · needs attention — 60 °C"),
            "[srv] Smart pool home - needs attention - 60 deg C"
        );
    }

    #[test]
    fn agents_take_their_events_and_levels() {
        let a = agent("webhook", json!({ "url": "http://x" }));
        assert!(a.takes("disks", NotificationLevel::Error));
        assert!(!a.takes("disks", NotificationLevel::Info));
        assert!(!a.takes("apps", NotificationLevel::Error));
    }

    #[test]
    fn secrets_are_never_shown() {
        let view = agent("telegram", json!({ "token": "123:abc", "chat": "42" })).view();
        assert_eq!(view.config.get("chat").and_then(Value::as_str), Some("42"));
        assert!(!view.config.contains_key("token"));
        assert_eq!(view.secrets_set, ["token"]);
    }

    #[test]
    fn an_empty_secret_keeps_the_stored_one() {
        let old = agent(
            "ntfy",
            json!({ "server": "https://ntfy.sh", "topic": "t", "token": "keep" }),
        );
        let req = AgentRequest {
            name: "phone".into(),
            kind: "ntfy".into(),
            enabled: true,
            allow_local_network: false,
            min_level: NotificationLevel::Info,
            events: vec!["pools".into()],
            config: json!({ "server": "https://ntfy.sh", "topic": "u", "token": "" })
                .as_object()
                .unwrap()
                .clone(),
            clear: None,
        };
        let merged = merge(req, Some(old)).unwrap();
        assert_eq!(merged.text("token"), Some("keep"));
        assert_eq!(merged.text("topic"), Some("u"));
    }

    fn request(kind: &str, config: Value) -> AgentRequest {
        AgentRequest {
            name: "phone".into(),
            kind: kind.into(),
            enabled: true,
            allow_local_network: false,
            min_level: NotificationLevel::Info,
            events: vec!["pools".into()],
            config: config.as_object().unwrap().clone(),
            clear: None,
        }
    }

    #[test]
    fn a_new_destination_doesn_t_get_the_old_secrets() {
        let old = agent(
            "gotify",
            json!({ "server": "https://gotify.home", "token": "keep" }),
        );
        // Same server: the token stays.
        let same = merge(
            request(
                "gotify",
                json!({ "server": "https://gotify.home/", "token": "" }),
            ),
            Some(old.clone()),
        )
        .unwrap();
        assert_eq!(same.text("token"), Some("keep"));
        // A path that differs only in case is another destination: a
        // reverse proxy can route /Team and /team to different tenants.
        let tenant = agent(
            "gotify",
            json!({ "server": "https://gotify.home/Team", "token": "keep" }),
        );
        let other = merge(
            request(
                "gotify",
                json!({ "server": "https://gotify.home/team", "token": "" }),
            ),
            Some(tenant.clone()),
        );
        assert!(other.unwrap_err().message.contains("again"));
        let host_case = merge(
            request(
                "gotify",
                json!({ "server": "HTTPS://Gotify.Home/Team/", "token": "" }),
            ),
            Some(tenant),
        )
        .unwrap();
        assert_eq!(host_case.text("token"), Some("keep"));
        // Another server: the token must be entered again.
        let moved = merge(
            request(
                "gotify",
                json!({ "server": "https://evil.example", "token": "" }),
            ),
            Some(old.clone()),
        );
        assert!(moved.unwrap_err().message.contains("again"));
        let entered = merge(
            request(
                "gotify",
                json!({ "server": "https://evil.example", "token": "new" }),
            ),
            Some(old.clone()),
        )
        .unwrap();
        assert_eq!(entered.text("token"), Some("new"));
        let smtp = agent(
            "smtp",
            json!({ "host": "mail.home", "port": "587", "security": "starttls", "user": "me", "password": "pw", "from": "a@b.c", "to": "d@e.f" }),
        );
        let moved = merge(
            request(
                "smtp",
                json!({ "host": "mail.evil", "port": "587", "security": "starttls", "user": "me", "password": "", "from": "a@b.c", "to": "d@e.f" }),
            ),
            Some(smtp.clone()),
        );
        assert!(moved.is_err());
        let downgraded = merge(
            request(
                "smtp",
                json!({ "host": "mail.home", "port": "587", "security": "none", "user": "me", "password": "", "from": "a@b.c", "to": "d@e.f" }),
            ),
            Some(smtp),
        );
        assert!(
            downgraded.is_err(),
            "a change of security is a new destination"
        );
        // Cleared on request.
        let mut clear = request("gotify", json!({ "server": "https://gotify.home" }));
        clear.clear = Some(vec!["token".into()]);
        assert!(
            merge(clear, Some(old.clone())).is_err(),
            "gotify needs its token"
        );
        // Errors don't carry the secret.
        assert_eq!(
            without_secrets(&old, "403 for https://gotify.home/message?token=keep"),
            "403 for https://gotify.home/message?token=[hidden]"
        );
    }

    #[test]
    fn requests_per_service() {
        let m = message(NotificationLevel::Error);
        let Outgoing::Http {
            url, headers, body, ..
        } = build(
            &agent(
                "ntfy",
                json!({ "server": "https://ntfy.example/", "topic": "home", "token": "tk" }),
            ),
            &m,
        )
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(url, "https://ntfy.example/home");
        assert!(
            headers.contains(&("Priority".into(), "urgent".into()))
                && headers.contains(&("Authorization".into(), "Bearer tk".into()))
        );
        assert_eq!(body, "5 bad sectors");
        let mut lan_gotify = agent(
            "gotify",
            json!({ "server": "http://10.0.0.2:80", "token": "a b" }),
        );
        // LAN address is refused by default, allowed with explicit opt-in.
        assert!(build(&lan_gotify, &m).is_err());
        lan_gotify.allow_local_network = true;
        let Outgoing::Http { url, .. } = build(&lan_gotify, &m).unwrap() else {
            panic!()
        };
        assert_eq!(url, "http://10.0.0.2/message?token=a%20b");
        let Outgoing::Http { url, body, .. } = build(
            &agent("telegram", json!({ "token": "1:x", "chat": "-100" })),
            &m,
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(url, "https://api.telegram.org/bot1:x/sendMessage");
        assert!(body.contains("\"chat_id\":\"-100\""));
        let Outgoing::Http { body, .. } =
            build(&agent("pushover", json!({ "token": "t", "user": "u" })), &m).unwrap()
        else {
            panic!()
        };
        assert!(
            body.contains("title=%5Bharbor%5D%20Disk%20sdb%20is%20failing")
                && body.contains("priority=1")
        );
        assert!(
            build(
                &agent("discord", json!({ "url": "javascript:alert(1)" })),
                &m
            )
            .is_err()
        );
        let Outgoing::Mail {
            port, to, subject, ..
        } = build(
            &agent(
                "smtp",
                json!({ "host": "mail", "from": "nas@home.lan", "to": "a@b.c, d@e.f" }),
            ),
            &m,
        )
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (port, to.len(), subject.as_str()),
            (587, 2, "[harbor] Disk sdb is failing")
        );
        assert!(
            build(
                &agent(
                    "smtp",
                    json!({ "host": "mail", "from": "nope", "to": "a@b.c" })
                ),
                &m
            )
            .is_err()
        );
    }

    #[test]
    fn webhooks_are_signed_when_a_secret_is_set() {
        let Outgoing::Http { headers, body, .. } = build(
            &agent("webhook", json!({ "url": "https://hook", "secret": "s3" })),
            &message(NotificationLevel::Warning),
        )
        .unwrap() else {
            panic!()
        };
        let signature = headers
            .iter()
            .find(|(k, _)| k == "X-Enzimos-Signature")
            .unwrap()
            .1
            .clone();
        let mut mac = Hmac::<Sha256>::new_from_slice(b"s3").unwrap();
        mac.update(body.as_bytes());
        let hex: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(signature, format!("sha256={hex}"));
        assert!(body.contains("\"event\":\"disks\"") && body.contains("\"level\":\"warning\""));
    }

    #[test]
    fn ssrf_and_host_allowlists_are_enforced() {
        let m = message(NotificationLevel::Warning);
        // Loopback, metadata, link-local, localhost, and credentials in URL are
        // always rejected even with allow_local_network = true.
        for bad in [
            "http://127.0.0.1:8080/hook",
            "http://[::1]:8080/hook",
            "http://[::ffff:127.0.0.1]/hook",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest",
            "http://[fe80::1]/hook",
            "http://localhost/hook",
            "http://sub.localhost/hook",
            "https://user:pass@example.com/hook",
        ] {
            let mut a = agent("webhook", json!({ "url": bad }));
            assert!(build(&a, &m).is_err(), "{bad} default");
            a.allow_local_network = true;
            assert!(build(&a, &m).is_err(), "{bad} allow_local_network");
        }
        // RFC1918 LAN is refused by default and allowed when opted in.
        let mut lan_hook = agent("webhook", json!({ "url": "http://192.168.1.50:9000/hook" }));
        assert!(build(&lan_hook, &m).is_err());
        lan_hook.allow_local_network = true;
        assert!(build(&lan_hook, &m).is_ok());

        // Discord and Slack enforce HTTPS + exact host & path allowlists and refuse local opt-in.
        assert!(
            build(
                &agent(
                    "discord",
                    json!({ "url": "https://discord.com/api/webhooks/1/tok" })
                ),
                &m
            )
            .is_ok()
        );
        assert!(
            build(
                &agent(
                    "discord",
                    json!({ "url": "https://evil.example/api/webhooks/1/tok" })
                ),
                &m
            )
            .is_err()
        );
        assert!(
            build(
                &agent(
                    "slack",
                    json!({ "url": "https://hooks.slack.com/services/T/B/X" })
                ),
                &m
            )
            .is_ok()
        );
        assert!(
            build(
                &agent(
                    "slack",
                    json!({ "url": "https://evil.example/services/T/B/X" })
                ),
                &m
            )
            .is_err()
        );
        let mut bad_discord = request(
            "discord",
            json!({ "url": "https://discord.com/api/webhooks/1/tok" }),
        );
        bad_discord.allow_local_network = true;
        assert!(merge(bad_discord, None).is_err());

        // ntfy topic & telegram token/chat injection rejected.
        assert!(
            build(
                &agent(
                    "ntfy",
                    json!({ "server": "https://ntfy.sh", "topic": "../admin" })
                ),
                &m
            )
            .is_err()
        );
        assert!(
            build(
                &agent(
                    "telegram",
                    json!({ "token": "123:abc/../../x", "chat": "42" })
                ),
                &m
            )
            .is_err()
        );
        // SMTP refuses localhost / loopback / link-local even with allow_local_network.
        let mut bad_smtp = agent(
            "smtp",
            json!({ "host": "127.0.0.1", "from": "a@b.c", "to": "d@e.f" }),
        );
        bad_smtp.allow_local_network = true;
        assert!(build(&bad_smtp, &m).is_err());
    }

    #[test]
    fn secrets_are_sealed_at_rest_and_tamper_fails_closed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let sealer = Sealer::for_tests();
        let mut a = agent(
            "webhook",
            json!({ "url": "https://hook.example/x", "secret": "super-secret-hmac-key" }),
        );
        a.id = 0;
        let id = save(&conn, &a, &sealer).unwrap();
        // Raw DB row must never contain the plaintext secret.
        let (raw_config, raw_sealed): (String, Vec<u8>) = conn
            .query_row(
                "SELECT config, sealed_secrets FROM notification_agents WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(!raw_config.contains("super-secret-hmac-key"));
        assert!(!raw_sealed.is_empty());
        assert!(
            !raw_sealed
                .windows("super-secret-hmac-key".len())
                .any(|w| w == b"super-secret-hmac-key")
        );
        // Round-trip decrypts cleanly with the right sealer.
        let loaded = one(&conn, id, &sealer).unwrap().unwrap();
        assert_eq!(loaded.text("secret"), Some("super-secret-hmac-key"));
        // Wrong key or tampered ciphertext fails closed.
        let wrong_sealer = Sealer::for_tests();
        assert!(one(&conn, id, &wrong_sealer).is_err());
        let mut tampered = raw_sealed;
        *tampered.last_mut().unwrap() ^= 1;
        conn.execute(
            "UPDATE notification_agents SET sealed_secrets = ?2 WHERE id = ?1",
            params![id, tampered],
        )
        .unwrap();
        assert!(one(&conn, id, &sealer).is_err());
    }

    #[test]
    fn rate_limiter_blocks_burst_and_recovers_after_window() {
        let map: Mutex<HashMap<i64, Vec<Instant>>> = Mutex::new(HashMap::new());
        let t0 = Instant::now();
        for i in 0..TEST_RATE_MAX {
            assert!(
                check_rate_limit(
                    &map,
                    7,
                    TEST_RATE_WINDOW,
                    TEST_RATE_MAX,
                    t0 + Duration::from_secs(i as u64)
                )
                .is_ok()
            );
        }
        let wait = check_rate_limit(
            &map,
            7,
            TEST_RATE_WINDOW,
            TEST_RATE_MAX,
            t0 + Duration::from_secs(10),
        )
        .unwrap_err();
        assert!((45..=60).contains(&wait), "wait={wait}");
        // After window elapses, requests succeed again and stale keys are pruned.
        assert!(
            check_rate_limit(
                &map,
                8,
                TEST_RATE_WINDOW,
                TEST_RATE_MAX,
                t0 + Duration::from_secs(65)
            )
            .is_ok()
        );
        assert!(
            !map.lock().unwrap().contains_key(&7),
            "stale key 7 should be pruned"
        );
    }

    #[test]
    fn smtp_pins_resolved_ip_against_dns_rebinding_and_rejects_alternate_ipv4_literals() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Resolver that would rebind to 127.0.0.1 if called a second time.
        let calls = AtomicUsize::new(0);
        let rebinding_resolver =
            |_h: &str, p: u16| -> std::result::Result<Vec<SocketAddr>, String> {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(vec![SocketAddr::new("93.184.216.34".parse().unwrap(), p)])
                } else {
                    Ok(vec![SocketAddr::new("127.0.0.1".parse().unwrap(), p)])
                }
            };
        let (pinned, _builder) = build_smtp_transport(
            "mail.example.com",
            587,
            "starttls",
            false,
            rebinding_resolver,
        )
        .unwrap();
        assert_eq!(pinned, "93.184.216.34".parse::<IpAddr>().unwrap());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "resolver must be called exactly once"
        );
        // Second call now sees 127.0.0.1 and fails closed even with allow_local_network=true.
        assert!(
            build_smtp_transport("mail.example.com", 587, "none", true, rebinding_resolver,)
                .is_err()
        );
        // Alternate IPv4 encodings are rejected at save time too.
        let m = message(NotificationLevel::Warning);
        for encoded in ["2130706433", "0x7f000001", "127.1"] {
            let mut bad = agent(
                "smtp",
                json!({ "host": encoded, "from": "a@b.c", "to": "d@e.f" }),
            );
            bad.allow_local_network = true;
            assert!(build(&bad, &m).is_err(), "{encoded} should fail save check");
        }
        // URL normalization: IDN host is punycoded so ureq parses the exact same URL.
        let norm = validate_http_url("https://bücher.example/hook", false, None).unwrap();
        assert_eq!(norm, "https://xn--bcher-kva.example/hook");
    }

    #[test]
    fn summarize_smart_pools_reports_fast_mirror_degraded_rebuilding_and_replace_needed() {
        let status = json!({
            "pools": [{
                "pool": "p1",
                "recordState": "ready",
                "inventory": {
                    "degraded": false,
                    "fastMirrorStatus": [
                        { "mounted": true, "degraded": true, "rebuilding": false, "nextAction": "replace-side" },
                        { "mounted": true, "degraded": true, "rebuilding": true, "nextAction": "rebuilding" }
                    ]
                }
            }]
        });
        let line = summarize_smart_pools(&status).unwrap();
        assert!(line.contains("1 degraded/quarantined"), "{line}");
        assert!(line.contains("1 with pending jobs or recovery"), "{line}");
        assert!(
            line.contains("Fast mirrors: 2 degraded, 1 rebuilding, 1 replace-needed"),
            "{line}"
        );
    }
}
