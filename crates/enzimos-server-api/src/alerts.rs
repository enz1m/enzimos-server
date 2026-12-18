//! Notification agents: email, ntfy, Gotify, Pushover, Discord, Telegram,
//! Slack and webhooks. Each notification the server records goes to every
//! enabled agent that takes its event and level, besides the dashboard and
//! paired desktops. A daily summary goes to agents that take `summary`.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{
    AGENT_KINDS, AgentRequest, AlertSettings, EVENTS, Notification, NotificationAgent,
    NotificationLevel,
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};

pub const SCHEMA: &str = "
CREATE TABLE notification_agents (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    min_level TEXT NOT NULL,
    events TEXT NOT NULL,
    config TEXT NOT NULL,
    last_error TEXT
);
";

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

/// A stored agent, with its secrets.
#[derive(Debug, Clone)]
struct Stored {
    id: i64,
    name: String,
    kind: String,
    enabled: bool,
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

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
    let events: String = r.get(5)?;
    let config: String = r.get(6)?;
    Ok(Stored {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        enabled: r.get::<_, i64>(3)? != 0,
        min_level: parse_level(&r.get::<_, String>(4)?),
        events: serde_json::from_str(&events).unwrap_or_default(),
        config: serde_json::from_str(&config).unwrap_or_default(),
        last_error: r.get(7)?,
    })
}

const COLUMNS: &str = "id, name, kind, enabled, min_level, events, config, last_error";

fn all(conn: &Connection) -> Result<Vec<Stored>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM notification_agents ORDER BY id"
    ))?;
    let rows = statement
        .query_map([], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn one(conn: &Connection, id: i64) -> Result<Option<Stored>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM notification_agents WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

fn save(conn: &Connection, agent: &Stored) -> Result<i64> {
    let events = serde_json::to_string(&agent.events).expect("json");
    let config = serde_json::to_string(&agent.config).expect("json");
    let level = level_name(agent.min_level);
    if agent.id == 0 {
        conn.execute(
            "INSERT INTO notification_agents (name, kind, enabled, min_level, events, config) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![agent.name, agent.kind, agent.enabled as i64, level, events, config],
        )?;
        Ok(conn.last_insert_rowid())
    } else {
        conn.execute(
            "UPDATE notification_agents SET name = ?2, enabled = ?3, min_level = ?4, events = ?5, config = ?6, last_error = NULL WHERE id = ?1",
            params![agent.id, agent.name, agent.enabled as i64, level, events, config],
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
    let agents = state.store.run(|c| all(c)).await?;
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
    // The message must be buildable: addresses parse, URLs are http(s).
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
    let saved = state
        .store
        .run(move |conn| {
            let id = save(conn, &agent)?;
            one(conn, id)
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
    let old = state
        .store
        .run(move |conn| one(conn, id))
        .await?
        .ok_or_else(not_found)?;
    let agent = merge(req, Some(old))?;
    let saved = state
        .store
        .run(move |conn| {
            save(conn, &agent)?;
            one(conn, id)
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
/// reports what the service answered.
async fn test(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<i64>,
) -> Result<Json<Value>> {
    let agent = state
        .store
        .run(move |conn| one(conn, id))
        .await?
        .ok_or_else(not_found)?;
    let message = Message::test(&crate::hostname());
    let result = deliver(agent.clone(), message).await;
    let error = result.as_ref().err().cloned();
    state
        .store
        .run(move |conn| record_result(conn, id, error.as_deref()))
        .await?;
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
    _admin: Admin,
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
    },
}

fn http_url(text: &str) -> Result<String> {
    let lower = text.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://"))
        || text.contains(char::is_whitespace)
    {
        return Err(Error::bad_request(
            "request-invalid",
            format!("{text} is not an http(s) address"),
        ));
    }
    Ok(text.trim_end_matches('/').to_owned())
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
    Ok(match agent.kind.as_str() {
        "smtp" => {
            let to: Vec<String> = get("to").split([',', ' ']).filter(|s| !s.is_empty()).map(String::from).collect();
            for address in to.iter().chain(std::iter::once(&get("from"))) {
                address
                    .parse::<lettre::Address>()
                    .map_err(|_| Error::bad_request("request-invalid", format!("{address} is not an email address")))?;
            }
            Outgoing::Mail {
                host: get("host"),
                port: get("port").parse().unwrap_or(587),
                security: agent.text("security").unwrap_or("starttls").to_owned(),
                user: agent.text("user").map(String::from),
                password: agent.text("password").map(String::from),
                from: get("from"),
                to,
                subject: m.subject(),
                body: format!("{}\n\n{}\n", m.body, m.server),
            }
        }
        "ntfy" => {
            let mut headers = vec![
                ("Title".to_owned(), m.subject()),
                ("Priority".to_owned(), ["default", "high", "urgent"][urgent as usize].to_owned()),
                ("Tags".to_owned(), ["information_source", "warning", "rotating_light"][urgent as usize].to_owned()),
            ];
            if let Some(token) = agent.text("token") {
                headers.push(("Authorization".into(), format!("Bearer {token}")));
            }
            Outgoing::Http { url: format!("{}/{}", http_url(&get("server"))?, get("topic")), headers, body: m.body.clone() }
        }
        "gotify" => Outgoing::Http {
            url: format!("{}/message?{}", http_url(&get("server"))?, form(&[("token", &get("token"))])),
            headers: vec![json_type],
            body: json!({ "title": m.subject(), "message": m.body, "priority": ([3, 6, 9][urgent as usize]) }).to_string(),
        },
        "pushover" => Outgoing::Http {
            url: "https://api.pushover.net/1/messages.json".into(),
            headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
            body: form(&[("token", &get("token")), ("user", &get("user")), ("title", &m.subject()), ("message", &m.body), ("priority", ["0", "1", "1"][urgent as usize])]),
        },
        "discord" => Outgoing::Http {
            url: http_url(&get("url"))?,
            headers: vec![json_type],
            body: json!({ "username": m.server, "embeds": [{ "title": m.title, "description": m.body, "color": ([0x3b82f6, 0xf59e0b, 0xdc2626][urgent as usize]) }] }).to_string(),
        },
        "slack" => Outgoing::Http {
            url: http_url(&get("url"))?,
            headers: vec![json_type],
            body: json!({ "text": format!("*{}*\n{}", m.subject(), m.body) }).to_string(),
        },
        "telegram" => Outgoing::Http {
            url: format!("https://api.telegram.org/bot{}/sendMessage", get("token")),
            headers: vec![json_type],
            body: json!({ "chat_id": get("chat"), "text": format!("{}\n{}", m.subject(), m.body) }).to_string(),
        },
        "webhook" => {
            let body = json!({ "server": m.server, "event": m.event, "level": level_name(m.level), "title": m.title, "body": m.body, "at": m.at }).to_string();
            let mut headers = vec![json_type];
            if let Some(secret) = agent.text("secret") {
                let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
                mac.update(body.as_bytes());
                let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
                headers.push(("X-Enzimos-Signature".into(), format!("sha256={hex}")));
            }
            Outgoing::Http { url: http_url(&get("url"))?, headers, body }
        }
        other => return Err(Error::bad_request("request-invalid", format!("unknown agent kind {other}"))),
    })
}

/// Sends one message through one agent; the error says what went wrong.
async fn deliver(agent: Stored, message: Message) -> std::result::Result<(), String> {
    let outgoing = build(&agent, &message).map_err(|e| without_secrets(&agent, &e.message))?;
    tokio::task::spawn_blocking(move || send(outgoing))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| without_secrets(&agent, &e))
}

fn send(outgoing: Outgoing) -> std::result::Result<(), String> {
    match outgoing {
        Outgoing::Http { url, headers, body } => {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(20)))
                .http_status_as_error(false)
                .build()
                .into();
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
        } => {
            use lettre::Transport;
            use lettre::message::header::ContentType;
            let mut builder = lettre::Message::builder()
                .from(from.parse().map_err(|e| format!("{e}"))?)
                .subject(subject)
                .header(ContentType::TEXT_PLAIN);
            for address in &to {
                builder = builder.to(address.parse().map_err(|e| format!("{e}"))?);
            }
            let email = builder.body(body).map_err(|e| e.to_string())?;
            let transport = match security.as_str() {
                "tls" => lettre::SmtpTransport::relay(&host),
                "none" => Ok(lettre::SmtpTransport::builder_dangerous(&host)),
                _ => lettre::SmtpTransport::starttls_relay(&host),
            }
            .map_err(|e| e.to_string())?;
            let mut transport = transport.port(port).timeout(Some(Duration::from_secs(20)));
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
/// background.
pub fn dispatch(state: &AppState, event: &str, notification: &Notification) {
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
        let Ok(agents) = state.store.run(|c| all(c)).await else {
            return;
        };
        for agent in agents
            .into_iter()
            .filter(|a| a.takes(&message.event, message.level))
        {
            let id = agent.id;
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
            let message = Message {
                server: crate::hostname(),
                event: "summary".into(),
                level: NotificationLevel::Info,
                title: "Daily summary".into(),
                body,
                at: state.now(),
            };
            let Ok(agents) = state.store.run(|c| all(c)).await else {
                continue;
            };
            for agent in agents
                .into_iter()
                .filter(|a| a.takes("summary", NotificationLevel::Info))
            {
                let id = agent.id;
                let error = deliver(agent, message.clone()).await.err();
                let _ = state
                    .store
                    .run(move |conn| record_result(conn, id, error.as_deref()))
                    .await;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(kind: &str, config: Value) -> Stored {
        Stored {
            id: 1,
            name: "a".into(),
            kind: kind.into(),
            enabled: true,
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
        let Outgoing::Http { url, headers, body } = build(
            &agent(
                "ntfy",
                json!({ "server": "https://ntfy.example/", "topic": "home", "token": "tk" }),
            ),
            &m,
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(url, "https://ntfy.example/home");
        assert!(
            headers.contains(&("Priority".into(), "urgent".into()))
                && headers.contains(&("Authorization".into(), "Bearer tk".into()))
        );
        assert_eq!(body, "5 bad sectors");
        let Outgoing::Http { url, .. } = build(
            &agent(
                "gotify",
                json!({ "server": "http://10.0.0.2:80", "token": "a b" }),
            ),
            &m,
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(url, "http://10.0.0.2:80/message?token=a%20b");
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
}
