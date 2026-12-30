//! Sign-in, sessions, second factor and first-run setup.

pub(crate) mod keys;
pub(crate) mod lease;
pub mod limiter;
pub(crate) mod oidc;

pub(crate) const ACCESS_SCHEMA: &str = "
CREATE TABLE api_keys (
 id TEXT PRIMARY KEY, digest BLOB NOT NULL UNIQUE,
 owner INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
 label TEXT NOT NULL, scope TEXT NOT NULL CHECK(scope IN ('read','admin')),
 expires INTEGER NOT NULL, last_used INTEGER, window INTEGER NOT NULL DEFAULT 0,
 uses INTEGER NOT NULL DEFAULT 0
);
ALTER TABLE sessions ADD COLUMN oidc_role TEXT CHECK(oidc_role IN ('member','admin'));
CREATE TABLE oidc_config (id INTEGER PRIMARY KEY CHECK(id=1), sealed BLOB NOT NULL);
CREATE TABLE oidc_links (
 issuer TEXT NOT NULL, subject TEXT NOT NULL,
 owner INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
 automatic INTEGER NOT NULL,
 PRIMARY KEY(issuer,subject)
);
";
pub mod password;
pub mod way_back;
pub use enzimos_server_system::totp;

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Account, CSRF_HEADER, LoginRequest, LoginResponse, PasswordChangeRequest, RecoveryCodes, Role,
    Session, SetupRequest, TotpCodeRequest, TotpLoginRequest, TotpSetup,
};
use enzimos_server_system::storage::shares;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{Error, Result};
use crate::store::{self, AccountRow};
use crate::{AppState, random};

/// The session cookie. `__Host-` makes browsers require Secure, Path=/ and no Domain.
pub const COOKIE: &str = "__Host-enzimos-session";
/// A session ends after this long without a request.
pub const IDLE_SECONDS: i64 = 60 * 60;
pub const ABSOLUTE_SECONDS: i64 = 12 * 60 * 60;
/// A password step is valid this long for its second factor.
const PENDING_SECONDS: i64 = 5 * 60;
/// Wrong codes allowed per pending sign-in before it is discarded.
const PENDING_ATTEMPTS: u32 = 5;
const RECOVERY_CODE_COUNT: usize = 10;
const ISSUER: &str = "enzimOS Server";

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(keys::routes())
        .merge(oidc::routes())
        .route("/setup", post(setup))
        .route("/session", get(session))
        .route("/auth/login", post(login))
        .route("/auth/login/totp", post(login_totp))
        .route("/auth/login/new-password", post(way_back::finish))
        .route(
            "/settings/way-back",
            get(way_back::read).put(way_back::switch),
        )
        .route(
            "/accounts/{name}/two-step-off",
            post(way_back::two_step_off),
        )
        .route("/auth/logout", post(logout))
        .route("/auth/password", post(change_password))
        .route("/auth/totp/setup", post(totp_setup))
        .route("/auth/totp/enable", post(totp_enable))
        .route("/auth/totp/disable", post(totp_disable))
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Lowercase letters, digits, `-` and `_`, starting with a letter, at most 32. Server accounts
/// become Unix accounts, so this follows the safe subset of Unix login names.
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Checks the name of an account about to be made. Its share login is a
/// system account of the same name, so names of other system accounts are out.
pub(crate) fn check_new_name(name: &str) -> Result<()> {
    if !valid_name(name) {
        return Err(Error::bad_request(
            "invalid-name",
            "use lowercase letters, digits, - and _",
        ));
    }
    let entry = nix::unistd::User::from_name(name).ok().flatten();
    if entry.is_some_and(|u| u.gecos.to_bytes() != shares::COMMENT.as_bytes()) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "name-reserved",
            "The server uses this name itself. Choose another one.",
        ));
    }
    Ok(())
}

pub(crate) fn account_view(row: &AccountRow) -> Account {
    Account {
        uid128: row.uid128.clone(),
        name: row.name.clone(),
        role: row.role,
        totp_enabled: row.totp_secret.is_some(),
        local_password: row.password_hash.is_empty().then_some(false),
        share_password: row.share_password_at.is_some(),
    }
}

pub struct Client(pub String);

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string());
        Ok(Client(addr.unwrap_or_else(|| "local".into())))
    }
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_owned())
}

/// A signed-in request. For any method other than GET and HEAD it also
/// requires the session's CSRF token and a same-origin request.
#[derive(Clone)]
pub struct SignedIn {
    pub account: AccountRow,
    pub token_hash: [u8; 32],
    pub csrf_token: String,
    /// Signed in here with the server password, not with an API key or through single sign-on.
    pub local: bool,
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        if parts.headers.contains_key(header::AUTHORIZATION) {
            return keys::authenticate(parts, state).await;
        }
        let token = session_token(&parts.headers).ok_or_else(Error::unauthorized)?;
        let token_hash = sha256(token.as_bytes());
        let now = state.now();
        let row = state
            .store
            .run(move |conn| {
                let Some(row) = store::session(conn, &token_hash)? else {
                    return Ok((None, false));
                };
                if row.last_seen < now - IDLE_SECONDS
                    || row.created_at < now - ABSOLUTE_SECONDS
                    || row.account.disabled
                {
                    store::delete_session(conn, &token_hash)?;
                    return Ok((None, true));
                }
                if now - row.last_seen >= 60 {
                    store::touch_session(conn, &token_hash, now)?;
                }
                Ok((Some(row), false))
            })
            .await?;
        if row.1 {
            end_sessions(state, &[token_hash]).await;
        }
        let row = row.0.ok_or_else(Error::unauthorized)?;
        // An IdP grant must not replace the local recovery path or mint
        // long-lived credentials independent of provider policy.
        if row.federated {
            let path = parts.uri.path();
            if path.starts_with("/settings/oidc")
                || path.starts_with("/keys")
                || (!matches!(parts.method, Method::GET | Method::HEAD)
                    && (path.starts_with("/accounts")
                        || path.starts_with("/auth/totp")
                        || path == "/auth/password"))
            {
                return Err(Error::forbidden("Sign in locally to manage credentials"));
            }
        }
        if !matches!(parts.method, Method::GET | Method::HEAD) {
            check_same_origin(&parts.headers, &parts.uri)?;
            let sent = parts
                .headers
                .get(CSRF_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if !bool::from(sent.as_bytes().ct_eq(row.csrf_token.as_bytes())) {
                return Err(Error::forbidden("missing or wrong CSRF token"));
            }
        }
        Ok(SignedIn {
            account: row.account,
            token_hash,
            csrf_token: row.csrf_token,
            local: !row.federated,
        })
    }
}

pub struct Admin(pub SignedIn);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let signed_in = SignedIn::from_request_parts(parts, state).await?;
        if signed_in.account.role != Role::Admin {
            return Err(Error::forbidden("administrators only"));
        }
        Ok(Admin(signed_in))
    }
}

/// An administrator who signed in here with the server password: not through
/// single sign-on and not with an API key.
pub struct LocalAdmin(pub SignedIn);

impl FromRequestParts<AppState> for LocalAdmin {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let Admin(signed_in) = Admin::from_request_parts(parts, state).await?;
        if !signed_in.local {
            return Err(Error::password_unavailable());
        }
        Ok(LocalAdmin(signed_in))
    }
}

/// Refuses cross-site requests: a browser always sends `Sec-Fetch-Site`, and
/// sends `Origin` on cross-origin and on non-GET requests. Non-browser clients
/// that send neither are allowed; they cannot carry a victim's cookie.
/// HTTP/2 names the host in the request's address instead of `Host`.
fn check_same_origin(headers: &HeaderMap, uri: &axum::http::Uri) -> Result<()> {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && site != "same-origin"
        && site != "none"
    {
        return Err(Error::forbidden("cross-site request refused"));
    }
    if let (Some(origin), Some(host)) = (
        headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
        uri.authority()
            .map(|a| a.as_str())
            .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok())),
    ) {
        let origin_host = origin
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(origin);
        if origin_host != host {
            return Err(Error::forbidden("cross-origin request refused"));
        }
    }
    Ok(())
}

fn session_cookie(token: &str, max_age: i64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .expect("token is URL-safe base64")
}

pub(crate) async fn audit(
    state: &AppState,
    actor: Option<String>,
    action: &'static str,
    client: String,
    outcome: &'static str,
) {
    let now = state.now();
    let result = state
        .store
        .run(move |conn| store::audit(conn, now, actor.as_deref(), action, &client, outcome))
        .await;
    if let Err(e) = result {
        tracing::error!(?e, "audit write failed");
    }
}

pub(crate) async fn session_is_active(
    state: &AppState,
    token_hash: [u8; 32],
    cookie_session: bool,
) -> bool {
    let now = state.now();
    state
        .store
        .run(move |conn| {
            if cookie_session {
                Ok(store::session(conn, &token_hash)?.is_some_and(|row| {
                    !row.account.disabled
                        && row.last_seen >= now - IDLE_SECONDS
                        && row.created_at >= now - ABSOLUTE_SECONDS
                }))
            } else {
                use rusqlite::OptionalExtension;
                let row: Option<(bool, i64)> = conn
                    .query_row(
                        "SELECT a.disabled, k.expires FROM api_keys k
                         JOIN accounts a ON a.id = k.owner WHERE k.digest = ?1",
                        [token_hash.as_slice()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(row.is_some_and(|(disabled, expires)| !disabled && expires > now))
            }
        })
        .await
        .unwrap_or(false)
}

/// Cleans up after deleted sessions: ends their open streams and transfers,
/// closes their terminals and drops their prepared encryption secrets.
pub(crate) async fn end_sessions(state: &AppState, hashes: &[[u8; 32]]) {
    let _ = state.updates.send(crate::dashboard::Update::SessionEnded);
    if hashes.is_empty() {
        return;
    }
    let ids: Vec<String> = hashes
        .iter()
        .map(|h| data_encoding::HEXLOWER.encode(h))
        .collect();
    let terminals = futures_util::future::join_all(ids.iter().map(|id| {
        state.system.call(crate::system::Call::Automation {
            actor: String::new(),
            session: id.clone(),
            request: serde_json::json!({"action":"logout"}),
        })
    }));
    let secrets = state.system.call(crate::system::Call::Query {
        name: "encryption-purge-session".into(),
        params: serde_json::json!({ "sessionIds": ids }),
    });
    let (terminals, _) = tokio::join!(terminals, secrets);
    for error in terminals.into_iter().filter_map(std::result::Result::err) {
        tracing::warn!(
            code = error.code,
            "terminals of an ended session are still open"
        );
    }
}

fn format_session_client(ip: &str, user_agent: Option<&str>) -> String {
    let addr = ip.strip_prefix("::ffff:").unwrap_or(ip);
    let ua = user_agent.unwrap_or("").trim();
    if ua.is_empty() {
        return addr.to_owned();
    }
    let device = if ua.contains("iPhone") || (ua.contains("Android") && ua.contains("Mobile")) {
        Some("Phone")
    } else if ua.contains("iPad") || ua.contains("Tablet") || ua.contains("Android") {
        Some("Tablet")
    } else if ua.contains("Macintosh")
        || ua.contains("Mac OS X")
        || ua.contains("Windows")
        || ua.contains("Linux")
        || ua.contains("CrOS")
    {
        Some("Computer")
    } else {
        None
    };
    let browser = if ua.contains("Edg/") || ua.contains("EdgA/") || ua.contains("EdgiOS/") {
        Some("Edge")
    } else if ua.contains("Firefox/") || ua.contains("FxiOS/") {
        Some("Firefox")
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        Some("Chrome")
    } else if ua.contains("Safari/") {
        Some("Safari")
    } else {
        None
    };
    match (device, browser) {
        (Some(d), Some(b)) => format!("{d}, {b} ({addr})"),
        (None, Some(b)) => format!("{b} ({addr})"),
        (Some(d), None) => format!("{d} ({addr})"),
        (None, None) => addr.to_owned(),
    }
}

async fn start_session(state: &AppState, account: AccountRow, client: String) -> Result<Response> {
    let token = random::token();
    let token_hash = sha256(token.as_bytes());
    let csrf_token = random::token();
    let now = state.now();
    let (id, csrf, c) = (account.id, csrf_token.clone(), client.clone());
    let expired = state
        .store
        .run(move |conn| {
            let expired = store::expire_sessions(conn, now - IDLE_SECONDS, now - ABSOLUTE_SECONDS)?;
            store::insert_session(conn, &token_hash, id, &csrf, now, &c)?;
            Ok(expired)
        })
        .await?;
    end_sessions(state, &expired).await;
    audit(state, Some(account.name.clone()), "sign-in", client, "ok").await;
    let body = LoginResponse::SignedIn {
        session: Session {
            locale: crate::settings::locale(state, &account.uid128).await?,
            account: account_view(&account),
            csrf_token,
        },
    };
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie(&token, ABSOLUTE_SECONDS));
    Ok(response)
}

async fn setup(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    Json(req): Json<SetupRequest>,
) -> Result<Response> {
    let keys = vec![format!("client:{client}"), "setup".to_owned()];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let Some(expected) = state.current_setup_token() else {
        return Err(crate::config_backup::no_setup_code(&state));
    };
    if !bool::from(req.setup_token.trim().as_bytes().ct_eq(expected.as_bytes())) {
        state.limiter.fail(&keys, now);
        audit(&state, None, "setup", client, "wrong-token").await;
        return Err(Error::forbidden("wrong setup code"));
    }
    check_new_name(&req.name)?;
    password::check_new(&req.password)?;
    // Held until the account is in and setup is closed on the root side: a restore can't start
    // meanwhile, and one already running turns this away.
    let reserved = state.reserve_setup().ok_or_else(|| {
        Error::new(
            StatusCode::CONFLICT,
            "restore-running",
            "a settings backup is being restored",
        )
    })?;
    // Its own task, so a request dropped half way (a closed connection)
    // doesn't stop it between the account and setup closing.
    let work = {
        let state = state.clone();
        let name = req.name.clone();
        let password = req.password.clone();
        let zone = req.time_zone.clone();
        tokio::spawn(async move {
            let _reserved = reserved;
            let hash = state.hasher.hash(password).await?;
            // Right before the account is written: the root service turns
            // this away over a restore that is running or didn't finish, and
            // holds off a restore until setup closes.
            state.system.call(crate::system::Call::BeginSetup).await?;
            let written = name.clone();
            let account = state
                .store
                .run(move |conn| {
                    let tx = conn.transaction()?;
                    if store::account_count(&tx)? > 0 {
                        return Ok(None);
                    }
                    let id = store::insert_account(&tx, &written, Role::Admin, &hash, now)?;
                    crate::updates::hold_setup(&tx, now)?;
                    let row = store::account_by_id(&tx, id)?;
                    tx.commit()?;
                    Ok(row)
                })
                .await?;
            let Some(account) = account else {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "already-set-up",
                    "the server already has an administrator",
                ));
            };
            state.finish_setup();
            if crate::config_backup::settle_setup(&state).await.is_err() {
                crate::spawn_setup_guard(state.clone());
            }
            crate::accounts::ensure_share_login(&state, &name).await;
            if let Some(zone) = zone {
                // The administrator can change it later under Settings.
                if let Err(e) = state
                    .system
                    .call(crate::system::Call::SetTimeZone { zone })
                    .await
                {
                    tracing::warn!(
                        code = e.code,
                        message = e.message,
                        "time zone not set at setup"
                    );
                }
            }
            Ok::<_, Error>(account)
        })
    };
    let account = work.await.map_err(Error::internal)??;
    audit(&state, Some(req.name), "setup", client.clone(), "ok").await;
    let label = format_session_client(
        &client,
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    start_session(&state, account, label).await
}

async fn session(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<Session>> {
    Ok(Json(Session {
        locale: crate::settings::locale(&state, &signed_in.account.uid128).await?,
        account: account_view(&signed_in.account),
        csrf_token: signed_in.csrf_token,
    }))
}

async fn login(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Response> {
    let name = req.name.trim().to_ascii_lowercase();
    let keys = vec![format!("account:{name}"), format!("client:{client}")];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let lookup = name.clone();
    let account = if valid_name(&name) {
        state
            .store
            .run(move |conn| store::account_by_name(conn, &lookup))
            .await?
    } else {
        None
    };
    let stored = account.as_ref().map(|a| a.password_hash.clone());
    // Never what was typed: that can be a password in the wrong field.
    let known = account.as_ref().map(|a| a.name.clone());
    let ok = state.hasher.verify(req.password.clone(), stored).await?;
    let way_back = account
        .as_ref()
        .filter(|_| !ok)
        .and_then(|a| way_back::redeem(&state, a, &req.password));
    let ok = ok || way_back.is_some();
    let Some(account) = account.filter(|a| ok && !a.disabled) else {
        state.limiter.fail(&keys, now);
        audit(&state, known, "sign-in", client, "wrong-password").await;
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "wrong-credentials",
            "wrong name or password",
        ));
    };
    if account.totp_secret.is_some() && way_back != Some(true) {
        let pending = random::token();
        let password = sha256(account.password_hash.as_bytes());
        let mut waiting = state.pending.lock().expect("pending lock");
        waiting.retain(|_, (_, at, ..)| now - *at < PENDING_SECONDS);
        waiting.insert(
            pending.clone(),
            (account.id, now, 0, password, way_back.is_some()),
        );
        drop(waiting);
        return Ok(Json(LoginResponse::TotpRequired {
            pending_token: pending,
        })
        .into_response());
    }
    state.limiter.succeed(&keys);
    if let Some(two_step_off) = way_back {
        return Ok(way_back::choose(&state, &account, two_step_off));
    }
    let label = format_session_client(
        &client,
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    start_session(&state, account, label).await
}

fn recovery_hash(code: &str) -> [u8; 32] {
    let normalized: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    sha256(normalized.as_bytes())
}

async fn login_totp(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    Json(req): Json<TotpLoginRequest>,
) -> Result<Response> {
    let now = state.now();
    let entry = {
        let mut pending = state.pending.lock().expect("pending lock");
        pending.retain(|_, (_, at, ..)| now - *at < PENDING_SECONDS);
        pending.get(&req.pending_token).copied()
    };
    let Some((account_id, _, attempts, password, way_back)) = entry else {
        return Err(way_back::expired());
    };
    let account = state
        .store
        .run(move |conn| store::account_by_id(conn, account_id))
        .await?
        // A password changed since the first step ends this sign-in.
        .filter(|a| !a.disabled && sha256(a.password_hash.as_bytes()) == password)
        .ok_or_else(Error::unauthorized)?;
    let keys = vec![
        format!("account:{}", account.name),
        format!("client:{client}"),
    ];
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let secret = account.totp_secret.clone().unwrap_or_default();
    let code = req.code.clone();
    let accepted = state
        .store
        .run(move |conn| {
            store::session_room(conn);
            if let Some(step) = totp::matching_step(&secret, &code, now) {
                return store::claim_totp_step(conn, account_id, step);
            }
            store::consume_recovery_code(conn, account_id, &recovery_hash(&code))
        })
        .await?;
    if !accepted {
        state.limiter.fail(&keys, now);
        {
            let mut pending = state.pending.lock().expect("pending lock");
            if attempts + 1 >= PENDING_ATTEMPTS {
                pending.remove(&req.pending_token);
            } else if let Some(entry) = pending.get_mut(&req.pending_token) {
                entry.2 = attempts + 1;
            }
        }
        audit(
            &state,
            Some(account.name),
            "sign-in-code",
            client,
            "wrong-code",
        )
        .await;
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "wrong-code",
            "wrong code",
        ));
    }
    let removed = {
        let mut pending = state.pending.lock().expect("pending lock");
        pending.remove(&req.pending_token)
    };
    state.limiter.succeed(&keys);
    if way_back {
        // A newer one-time password has ended this sign-in meanwhile.
        if removed.is_none() {
            return Err(way_back::expired());
        }
        return Ok(way_back::choose(&state, &account, false));
    }
    let label = format_session_client(
        &client,
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    start_session(&state, account, label).await
}

async fn logout(
    State(state): State<AppState>,
    Client(client): Client,
    signed_in: SignedIn,
) -> Result<Response> {
    let hash = signed_in.token_hash;
    state
        .store
        .run(move |conn| store::delete_session(conn, &hash))
        .await?;
    end_sessions(&state, &[hash]).await;
    audit(
        &state,
        Some(signed_in.account.name),
        "sign-out",
        client,
        "ok",
    )
    .await;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie("", 0));
    Ok(response)
}

pub(crate) async fn confirm_password(
    state: &AppState,
    signed_in: &SignedIn,
    client: &str,
    password: String,
) -> Result<()> {
    let keys = vec![
        format!("account:{}", signed_in.account.name),
        format!("client:{client}"),
    ];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    if !state
        .hasher
        .verify(password, Some(signed_in.account.password_hash.clone()))
        .await?
    {
        state.limiter.fail(&keys, now);
        audit(
            state,
            Some(signed_in.account.name.clone()),
            "password-check",
            client.to_owned(),
            "wrong",
        )
        .await;
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "wrong-password",
            "the current password is wrong",
        ));
    }
    Ok(())
}

async fn change_password(
    State(state): State<AppState>,
    Client(client): Client,
    signed_in: SignedIn,
    Json(req): Json<PasswordChangeRequest>,
) -> Result<StatusCode> {
    confirm_password(&state, &signed_in, &client, req.current_password).await?;
    password::check_new(&req.new_password)?;
    let hash = state.hasher.hash(req.new_password).await?;
    let (id, keep) = (signed_in.account.id, signed_in.token_hash);
    let deleted = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            store::set_password(&tx, id, &hash)?;
            crate::agents::end_access(&tx, id)?;
            let deleted = store::delete_other_sessions(&tx, id, &keep)?;
            tx.commit()?;
            Ok(deleted)
        })
        .await?;
    end_sessions(&state, &deleted).await;
    audit(
        &state,
        Some(signed_in.account.name),
        "password-change",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn totp_setup(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<TotpSetup>> {
    let secret = random::bytes::<{ totp::SECRET_BYTES }>();
    let id = signed_in.account.id;
    state
        .store
        .run(move |conn| store::set_totp_pending(conn, id, Some(&secret)))
        .await?;
    let uri = totp::uri(ISSUER, &signed_in.account.name, &secret);
    Ok(Json(TotpSetup {
        secret: totp::encode_secret(&secret),
        qr_svg: qr_svg(&uri)?,
        uri,
    }))
}

/// `text` as a QR code: one SVG path of dark modules, with a quiet zone.
pub(crate) fn qr_svg(text: &str) -> Result<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| Error::internal(e.to_string()))?;
    let width = code.width();
    let colors = code.to_colors();
    let mut path = String::new();
    for (i, color) in colors.iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let _ = std::fmt::Write::write_fmt(
                &mut path,
                format_args!("M{} {}h1v1h-1z", i % width + 4, i / width + 4),
            );
        }
    }
    let size = width + 8;
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" \
         shape-rendering=\"crispEdges\"><rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/>\
         <path fill=\"#000\" d=\"{path}\"/></svg>"
    ))
}

async fn totp_enable(
    State(state): State<AppState>,
    Client(client): Client,
    signed_in: SignedIn,
    Json(req): Json<TotpCodeRequest>,
) -> Result<Json<RecoveryCodes>> {
    let Some(secret) = signed_in.account.totp_pending.clone() else {
        return Err(Error::bad_request(
            "no-pending-secret",
            "start two-factor setup first",
        ));
    };
    let Some(step) = totp::matching_step(&secret, &req.code, state.now()) else {
        return Err(Error::bad_request("wrong-code", "wrong code"));
    };
    let codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let raw = data_encoding::BASE32_NOPAD
                .encode(&random::bytes::<10>())
                .to_ascii_lowercase();
            format!("{}-{}", &raw[..8], &raw[8..16])
        })
        .collect();
    let hashes: Vec<[u8; 32]> = codes.iter().map(|c| recovery_hash(c)).collect();
    let id = signed_in.account.id;
    state
        .store
        .run(move |conn| store::enable_totp(conn, id, step, &hashes))
        .await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "two-factor-enable",
        client,
        "ok",
    )
    .await;
    Ok(Json(RecoveryCodes { codes }))
}

async fn totp_disable(
    State(state): State<AppState>,
    Client(client): Client,
    signed_in: SignedIn,
    Json(req): Json<TotpCodeRequest>,
) -> Result<StatusCode> {
    let Some(secret) = signed_in.account.totp_secret.clone() else {
        return Ok(StatusCode::NO_CONTENT);
    };
    if !signed_in.account.password_hash.is_empty() {
        confirm_password(
            &state,
            &signed_in,
            &client,
            req.password.unwrap_or_default(),
        )
        .await?;
    }
    let id = signed_in.account.id;
    let keys = vec![
        format!("account:{}", signed_in.account.name),
        format!("client:{client}"),
    ];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let code = req.code.clone();
    let accepted = state
        .store
        .run(move |conn| match totp::matching_step(&secret, &code, now) {
            Some(step) => store::claim_totp_step(conn, id, step),
            None => store::consume_recovery_code(conn, id, &recovery_hash(&code)),
        })
        .await?;
    if !accepted {
        state.limiter.fail(&keys, now);
        audit(
            &state,
            Some(signed_in.account.name.clone()),
            "two-factor-disable",
            client,
            "wrong",
        )
        .await;
        return Err(Error::bad_request("wrong-code", "wrong code"));
    }
    state
        .store
        .run(move |conn| store::disable_totp(conn, id))
        .await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "two-factor-disable",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{HeaderMap, check_same_origin, header};

    #[test]
    fn an_http2_request_from_another_origin_is_refused() {
        let uri = "https://demo1.local/auth/logout".parse().unwrap();
        for (origin, ok) in [
            ("https://demo1.local", true),
            ("https://evil.example", false),
        ] {
            let headers = HeaderMap::from_iter([(header::ORIGIN, origin.parse().unwrap())]);
            assert_eq!(check_same_origin(&headers, &uri).is_ok(), ok, "{origin}");
        }
    }
}
