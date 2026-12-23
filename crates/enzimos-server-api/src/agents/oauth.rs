//! How an agent gets its access: OAuth 2.1 with PKCE for programs on the
//! person's own computer. The person answers on a page of the dashboard.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Extension, Form, FromRequestParts, Request, State,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use data_encoding::BASE64URL_NOPAD;
use enzimos_server_protocol::{
    AgentAccess, AgentAllow, AgentAllowed, AgentAsk, AgentAsker, AgentLevel, NotificationLevel,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::{Host, Url};

use super::{
    CONNECTIONS_PER_ACCOUNT, DAY, OFFERED, SANDBOXES, access_from, check_access, check_days,
    enabled, in_good_standing, level_name, sha256,
};
use crate::auth::{Client, LocalAdmin, confirm_password};
use crate::error::{Error, Result};
use crate::{AppState, random, store};

/// The dashboard page that asks the person.
const PAGE: &str = "/connect-agent";
const CODE_SECONDS: i64 = 60;
const ACCESS_SECONDS: i64 = 10 * 60;
const BODY_LIMIT: usize = 8 * 1024;
/// Tokens and registrations one address may ask for in a minute.
const REQUESTS_A_MINUTE: u32 = 30;
/// How many earlier refresh tokens are still recognised as stolen.
const TOKENS_KEPT: i64 = 1000;
const CLIENT_ID: &str = "agent-client";
const SCOPES: [&str; 4] = [
    "server:look",
    "server:everyday",
    "server:manage",
    "sandboxes",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

/// The address the agent used for this server, such as `https://tower.local`.
#[derive(Clone)]
pub(super) struct Origin(pub String);

/// Lets only programs on the local network through, and nothing while the
/// switch is off.
pub(super) async fn guard(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let refuse = |status: StatusCode, message: &'static str| (status, message).into_response();
    let on = state.store.run(|conn| enabled(conn)).await;
    if !matches!(on, Ok(true)) {
        return refuse(StatusCode::NOT_FOUND, "Not found");
    }
    let address = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_canonical());
    let forwarded = [
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-real-ip",
        "cf-connecting-ip",
    ]
    .iter()
    .any(|name| request.headers().contains_key(*name));
    let origin = local_origin(&state, request.uri(), request.headers());
    let (Some(origin), true) = (origin, !forwarded && address.is_some_and(is_near)) else {
        return refuse(
            StatusCode::FORBIDDEN,
            "Agents connect only from the server's own network and by its local name.",
        );
    };
    // No web page needs any of this.
    if request.headers().contains_key(header::ORIGIN) {
        return refuse(StatusCode::FORBIDDEN, "Web pages can't use this address.");
    }
    request.extensions_mut().insert(Origin(origin));
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The origin a request names, when it is one of the server's local names.
/// A public dashboard name doesn't count.
fn local_origin(state: &AppState, uri: &axum::http::Uri, headers: &HeaderMap) -> Option<String> {
    let authority = match uri.authority() {
        Some(authority) => authority.clone(),
        None => headers.get(header::HOST)?.to_str().ok()?.parse().ok()?,
    };
    let (name, _) = crate::app_names::authority(&authority)?;
    local_name(state, &name).then(|| format!("https://{authority}").to_ascii_lowercase())
}

fn local_name(state: &AppState, name: &str) -> bool {
    matches!(name, "localhost" | "127.0.0.1" | "::1")
        || name.eq_ignore_ascii_case(&state.name())
        || name.eq_ignore_ascii_case(&state.reach().0)
        || crate::app_names::is_local_interface_ip(name)
}

/// On a private network, or on the server's own IPv6 network. Containers and
/// virtual machines behind a bridge don't count.
fn is_near(ip: IpAddr) -> bool {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    let mut near = crate::tls::is_private(ip);
    for interface in &interfaces {
        let bridge = crate::tls::is_virtual_bridge(&interface.name);
        match (&interface.addr, ip) {
            (if_addrs::IfAddr::V4(own), IpAddr::V4(ip)) => {
                let mask = u32::from(own.netmask);
                if bridge && (u32::from(own.ip) ^ u32::from(ip)) & mask == 0 {
                    return false;
                }
            }
            (if_addrs::IfAddr::V6(own), IpAddr::V6(ip))
                if !own.ip.is_loopback()
                    && !ip.is_unicast_link_local()
                    && own.ip.segments()[..4] == ip.segments()[..4] =>
            {
                if bridge {
                    return false;
                }
                near = true;
            }
            _ => {}
        }
    }
    near
}

async fn resource(Extension(Origin(origin)): Extension<Origin>) -> Response {
    Json(json!({
        "resource": format!("{origin}/mcp"),
        "authorization_servers": [origin],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
    }))
    .into_response()
}

async fn metadata(Extension(Origin(origin)): Extension<Origin>) -> Response {
    Json(json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}{PAGE}"),
        "token_endpoint": format!("{origin}/oauth/token"),
        "registration_endpoint": format!("{origin}/oauth/register"),
        "revocation_endpoint": format!("{origin}/oauth/revoke"),
        "scopes_supported": SCOPES,
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

/// An error in the form OAuth defines.
struct Refused(StatusCode, &'static str);

impl From<Error> for Refused {
    fn from(e: Error) -> Self {
        if e.status == StatusCode::TOO_MANY_REQUESTS {
            return Refused(e.status, "slow_down");
        }
        Refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error")
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

const INVALID_REQUEST: Refused = Refused(StatusCode::BAD_REQUEST, "invalid_request");
const INVALID_GRANT: Refused = Refused(StatusCode::BAD_REQUEST, "invalid_grant");

/// A registered program. Nothing is stored: this comes back sealed as the
/// client's ID.
#[derive(Serialize, Deserialize)]
struct Registered {
    name: String,
    redirects: Vec<String>,
}

impl Registered {
    fn open(state: &AppState, id: &str) -> Option<Self> {
        let sealed = BASE64URL_NOPAD.decode(id.as_bytes()).ok()?;
        serde_json::from_slice(&state.sealer.open_for(CLIENT_ID, &sealed)?).ok()
    }
}

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    client_name: String,
    redirect_uris: Vec<String>,
}

/// The name without anything that could make it look like the page's own text.
fn plain_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| c.is_alphanumeric() || " -_.()".contains(*c))
        .take(40)
        .collect();
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if kept.is_empty() {
        "Agent".into()
    } else {
        kept
    }
}

/// An address on the computer the browser runs on.
fn loopback(address: &str) -> Option<Url> {
    let url = Url::parse(address).ok().filter(|_| address.len() <= 255)?;
    let here = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    (here
        && url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

/// Programs listen on whatever port is free, so the port may differ.
fn same_but_port(registered: &str, mut asked: Url) -> bool {
    let Some(mut registered) = loopback(registered) else {
        return false;
    };
    let _ = registered.set_port(None);
    let _ = asked.set_port(None);
    registered == asked
}

async fn register(
    State(state): State<AppState>,
    Client(client): Client,
    Json(req): Json<Registration>,
) -> Result<Response, Refused> {
    state
        .access_limits
        .check(format!("oauth:{client}"), state.now(), REQUESTS_A_MINUTE)?;
    let registered = Registered {
        name: plain_name(&req.client_name),
        redirects: req
            .redirect_uris
            .into_iter()
            .filter(|uri| loopback(uri).is_some())
            .take(4)
            .collect(),
    };
    if registered.redirects.is_empty() {
        return Err(Refused(StatusCode::BAD_REQUEST, "invalid_redirect_uri"));
    }
    let plain = serde_json::to_vec(&registered).map_err(Error::internal)?;
    let id = BASE64URL_NOPAD.encode(&state.sealer.seal_for(CLIENT_ID, &plain));
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "client_id": id,
            "client_id_issued_at": state.now(),
            "client_name": registered.name,
            "redirect_uris": registered.redirects,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response())
}

/// A checked request to connect.
struct Asking {
    client: [u8; 32],
    name: String,
    redirect: Url,
    /// Exactly as the agent wrote it; it must repeat it for its token.
    redirect_text: String,
    challenge: String,
    resource: String,
    state: Option<String>,
}

impl Asking {
    /// `page` is the origin the browser opened the page at. The token must be
    /// for this very server, not for another program on the same computer.
    fn read(state: &AppState, query: &str, page: &str) -> Option<Self> {
        let query = query.strip_prefix('?').unwrap_or(query);
        if query.len() > BODY_LIMIT {
            return None;
        }
        let mut fields = std::collections::HashMap::new();
        for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if fields.insert(name, value.into_owned()).is_some() {
                return None;
            }
        }
        let id = fields.remove("client_id")?;
        let registered = Registered::open(state, &id)?;
        let redirect_text = fields.remove("redirect_uri")?;
        let redirect = loopback(&redirect_text)?;
        let known = registered
            .redirects
            .iter()
            .any(|uri| same_but_port(uri, redirect.clone()));
        let challenge = fields.remove("code_challenge")?;
        if !known
            || fields.remove("response_type")? != "code"
            || fields.remove("code_challenge_method")? != "S256"
            || challenge.len() != 43
        {
            return None;
        }
        let resource = Url::parse(&fields.remove("resource")?).ok()?;
        if resource_text(&resource) != resource_text(&Url::parse(&format!("{page}/mcp")).ok()?) {
            return None;
        }
        Some(Self {
            client: sha256(id.as_bytes()),
            name: registered.name,
            redirect,
            redirect_text,
            challenge,
            resource: resource_text(&resource),
            state: fields.remove("state"),
        })
    }

    fn issuer(&self) -> &str {
        self.resource.trim_end_matches("/mcp")
    }

    /// Where the browser goes with the answer.
    fn answer(&self, key: &str, value: &str) -> String {
        let mut url = self.redirect.clone();
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair(key, value);
            if let Some(state) = &self.state {
                pairs.append_pair("state", state);
            }
            pairs.append_pair("iss", self.issuer());
        }
        url.into()
    }
}

fn resource_text(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

/// The origin the page asking this was opened at.
pub(super) struct Page(String);

impl FromRequestParts<AppState> for Page {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        local_origin(state, &parts.uri, &parts.headers)
            .map(Page)
            .ok_or_else(bad_ask)
    }
}

fn bad_ask() -> Error {
    Error::bad_request(
        "agent-request-invalid",
        "This request to connect can't be used. Start again from the agent.",
    )
}

async fn check_enabled(state: &AppState) -> Result<()> {
    if state.store.run(|conn| enabled(conn)).await? {
        return Ok(());
    }
    Err(Error::new(
        StatusCode::CONFLICT,
        "agents-off",
        "AI agents are turned off on this server.",
    ))
}

/// Who asks, for the page.
pub(super) async fn ask(
    State(state): State<AppState>,
    _admin: LocalAdmin,
    Page(page): Page,
    Json(req): Json<AgentAsk>,
) -> Result<Json<AgentAsker>> {
    check_enabled(&state).await?;
    let asking = Asking::read(&state, &req.query, &page).ok_or_else(bad_ask)?;
    Ok(Json(AgentAsker {
        decline: asking.answer("error", "access_denied"),
        name: asking.name,
        levels: OFFERED.to_vec(),
        sandboxes: SANDBOXES,
    }))
}

/// The person allows it.
pub(super) async fn connect(
    State(state): State<AppState>,
    LocalAdmin(signed_in): LocalAdmin,
    Client(client): Client,
    Page(page): Page,
    Json(req): Json<AgentAllow>,
) -> Result<Json<AgentAllowed>> {
    check_enabled(&state).await?;
    let asking = Asking::read(&state, &req.query, &page).ok_or_else(bad_ask)?;
    check_access(req.access)?;
    check_days(req.days)?;
    confirm_password(&state, &signed_in, &client, req.password).await?;
    let code = random::token();
    let digest = sha256(code.as_bytes());
    let redirect = asking.answer("code", &code);
    let now = state.now();
    let expires = now + CODE_SECONDS;
    let account = signed_in.account;
    let actor = account.name.clone();
    state
        .store
        .run(move |conn| {
            conn.execute(
                "INSERT INTO agent_codes(digest, session, owner, client, name, redirect, challenge,
                  resource, level, sandboxes, password, days, expires)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    &digest[..],
                    &signed_in.token_hash[..],
                    account.id,
                    &asking.client[..],
                    &asking.name,
                    asking.redirect_text,
                    asking.challenge,
                    asking.resource,
                    level_name(req.access.level),
                    req.access.sandboxes,
                    &sha256(account.password_hash.as_bytes())[..],
                    req.days,
                    expires
                ],
            )?;
            store::audit_agent(
                conn,
                now,
                &actor,
                &asking.name,
                "agent-allow",
                &client,
                "ok",
            )
        })
        .await?;
    Ok(Json(AgentAllowed { redirect }))
}

#[derive(Deserialize)]
struct TokenRequest {
    grant_type: String,
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
}

/// What a token request led to.
enum Grant {
    Refused,
    /// A refresh token came back after its replacement was used, so somebody
    /// has a copy. The connection is gone.
    Stolen {
        name: String,
        owner: String,
    },
    Given {
        access: AgentAccess,
        token: String,
        refresh: String,
        /// The account and the agent's name, when this is a new connection.
        connected: Option<(String, String)>,
    },
}

async fn token(
    State(state): State<AppState>,
    Client(client): Client,
    Form(req): Form<TokenRequest>,
) -> Result<Response, Refused> {
    let now = state.now();
    state
        .access_limits
        .check(format!("oauth:{client}"), now, REQUESTS_A_MINUTE)?;
    let agent = sha256(req.client_id.as_bytes());
    let grant = match req.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(redirect), Some(verifier)) =
                (req.code, req.redirect_uri, req.code_verifier)
            else {
                return Err(INVALID_REQUEST);
            };
            let resource = req.resource;
            state
                .store
                .run(move |conn| {
                    redeem(
                        conn,
                        now,
                        agent,
                        &code,
                        &redirect,
                        &verifier,
                        resource.as_deref(),
                    )
                })
                .await?
        }
        "refresh_token" => {
            let refresh = req.refresh_token.ok_or(INVALID_REQUEST)?;
            state
                .store
                .run(move |conn| renew(conn, now, agent, &refresh))
                .await?
        }
        _ => return Err(Refused(StatusCode::BAD_REQUEST, "unsupported_grant_type")),
    };
    match grant {
        Grant::Refused => Err(INVALID_GRANT),
        Grant::Stolen { name, owner } => {
            let agent = name.clone();
            // The person hears about it even when the entry can't be written.
            let _ = state
                .store
                .run(move |conn| {
                    store::audit_agent(
                        conn,
                        now,
                        &owner,
                        &agent,
                        "agent-token-reused",
                        &client,
                        "ok",
                    )
                })
                .await;
            let _ = crate::dashboard::notify_about(
                &state,
                "security",
                NotificationLevel::Warning,
                format!("{name} was disconnected"),
                "An old sign-in of this agent was used a second time, so somebody may have copied it. Connect the agent again if you still use it.".into(),
            )
            .await;
            Err(INVALID_GRANT)
        }
        Grant::Given {
            access,
            token,
            refresh,
            connected,
        } => {
            if let Some((owner, agent)) = connected {
                state
                    .store
                    .run(move |conn| {
                        store::audit_agent(
                            conn,
                            now,
                            &owner,
                            &agent,
                            "agent-connect",
                            &client,
                            "ok",
                        )
                    })
                    .await?;
            }
            Ok(Json(json!({
                "access_token": token,
                "token_type": "Bearer",
                "expires_in": ACCESS_SECONDS,
                "refresh_token": refresh,
                "scope": scope(access),
            }))
            .into_response())
        }
    }
}

fn scope(access: AgentAccess) -> String {
    let mut scopes = Vec::new();
    if access.level != AgentLevel::None {
        scopes.push(format!("server:{}", level_name(access.level)));
    }
    if access.sandboxes {
        scopes.push("sandboxes".into());
    }
    scopes.join(" ")
}

/// Stores the next pair of tokens of a connection.
fn issue(conn: &Connection, id: &str, number: i64, now: i64) -> Result<(String, String)> {
    let token = format!("eza_{}", random::token());
    let refresh = format!("ezr_{}", random::token());
    conn.execute(
        "INSERT INTO agent_tokens(connection, number, access, refresh, expires)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            number,
            &sha256(token.as_bytes())[..],
            &sha256(refresh.as_bytes())[..],
            now + ACCESS_SECONDS
        ],
    )?;
    Ok((token, refresh))
}

/// Trades a code for a connection. The code is gone afterwards either way.
fn redeem(
    conn: &mut Connection,
    now: i64,
    client: [u8; 32],
    code: &str,
    redirect: &str,
    verifier: &str,
    resource: Option<&str>,
) -> Result<Grant> {
    let digest = sha256(code.as_bytes());
    let challenge = BASE64URL_NOPAD.encode(&sha256(verifier.as_bytes()));
    let resource = resource.map(|r| Url::parse(r).map(|u| resource_text(&u)).unwrap_or_default());
    let tx = conn.transaction()?;
    let found = tx
        .query_row(
            "SELECT * FROM agent_codes WHERE digest = ?1 AND expires > ?2 AND client = ?3
              AND redirect = ?4 AND challenge = ?5 AND (?6 IS NULL OR resource = ?6)",
            params![&digest[..], now, &client[..], redirect, challenge, resource],
            |r| {
                Ok((
                    r.get::<_, i64>("owner")?,
                    r.get::<_, String>("name")?,
                    access_from(r)?,
                    r.get::<_, Vec<u8>>("password")?,
                    r.get::<_, i64>("days")?,
                ))
            },
        )
        .optional()?;
    tx.execute(
        "DELETE FROM agent_codes WHERE digest = ?1 OR expires <= ?2",
        params![&digest[..], now],
    )?;
    tx.execute("DELETE FROM agent_connections WHERE expires <= ?1", [now])?;
    let account = match &found {
        Some((owner, ..)) => store::account_by_id(&tx, *owner)?,
        None => None,
    };
    let (Some((owner, name, access, password, days)), Some(account)) = (found, account) else {
        tx.commit()?;
        return Ok(Grant::Refused);
    };
    // The same installation signing in again replaces its old connection.
    tx.execute(
        "DELETE FROM agent_connections WHERE owner = ?1 AND client = ?2",
        params![owner, &client[..]],
    )?;
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM agent_connections WHERE owner = ?1",
        [owner],
        |r| r.get(0),
    )?;
    if !in_good_standing(&account, &password) || count >= CONNECTIONS_PER_ACCOUNT {
        tx.commit()?;
        return Ok(Grant::Refused);
    }
    let id = data_encoding::HEXLOWER.encode(&random::bytes::<16>());
    tx.execute(
        "INSERT INTO agent_connections(id, owner, client, name, level, sandboxes, password, expires)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            owner,
            &client[..],
            name,
            level_name(access.level),
            access.sandboxes,
            password,
            now + days * DAY
        ],
    )?;
    let (token, refresh) = issue(&tx, &id, 1, now)?;
    tx.commit()?;
    Ok(Grant::Given {
        access,
        token,
        refresh,
        connected: Some((account.name, name)),
    })
}

/// Replaces a refresh token. The one before the newest works again only while
/// the newest was never used: then the reply was lost on the way.
fn renew(conn: &mut Connection, now: i64, client: [u8; 32], refresh: &str) -> Result<Grant> {
    let tx = conn.transaction()?;
    let found = tx
        .query_row(
            "SELECT c.*, t.number FROM agent_tokens t JOIN agent_connections c ON c.id = t.connection
             WHERE t.refresh = ?1 AND c.client = ?2",
            params![&sha256(refresh.as_bytes())[..], &client[..]],
            |r| {
                Ok((
                    r.get::<_, String>("id")?,
                    r.get::<_, i64>("owner")?,
                    r.get::<_, String>("name")?,
                    access_from(r)?,
                    r.get::<_, Vec<u8>>("password")?,
                    r.get::<_, i64>("expires")?,
                    r.get::<_, i64>("number")?,
                ))
            },
        )
        .optional()?;
    let Some((id, owner, name, access, password, expires, number)) = found else {
        return Ok(Grant::Refused);
    };
    let end = |tx: rusqlite::Transaction<'_>, grant: Grant| {
        tx.execute("DELETE FROM agent_connections WHERE id = ?1", [&id])?;
        tx.commit()?;
        Ok(grant)
    };
    let account = store::account_by_id(&tx, owner)?;
    let Some(account) = account.filter(|a| expires > now && in_good_standing(a, &password)) else {
        return end(tx, Grant::Refused);
    };
    let (newest, used): (i64, bool) = tx.query_row(
        "SELECT number, used FROM agent_tokens WHERE connection = ?1 ORDER BY number DESC LIMIT 1",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if number == newest - 1 && !used {
        tx.execute(
            "DELETE FROM agent_tokens WHERE connection = ?1 AND number = ?2",
            params![id, newest],
        )?;
    } else if number != newest {
        let owner = account.name;
        return end(tx, Grant::Stolen { name, owner });
    }
    tx.execute(
        "UPDATE agent_tokens SET used = 1 WHERE connection = ?1 AND number = ?2",
        params![id, number],
    )?;
    tx.execute(
        "DELETE FROM agent_tokens WHERE connection = ?1 AND number <= ?2",
        params![id, number - TOKENS_KEPT],
    )?;
    let (token, refresh) = issue(&tx, &id, number + 1, now)?;
    tx.commit()?;
    Ok(Grant::Given {
        access,
        token,
        refresh,
        connected: None,
    })
}

#[derive(Deserialize)]
struct Revocation {
    token: String,
}

/// The agent signs itself out. The answer never says whether the token was
/// known.
async fn revoke(
    State(state): State<AppState>,
    Client(client): Client,
    Form(req): Form<Revocation>,
) -> Result<StatusCode, Refused> {
    state
        .access_limits
        .check(format!("oauth:{client}"), state.now(), REQUESTS_A_MINUTE)?;
    let digest = sha256(req.token.as_bytes());
    state
        .store
        .run(move |conn| {
            conn.execute(
                "DELETE FROM agent_connections WHERE id IN
                 (SELECT connection FROM agent_tokens WHERE access = ?1 OR refresh = ?1)",
                [&digest[..]],
            )?;
            Ok(())
        })
        .await?;
    Ok(StatusCode::OK)
}
