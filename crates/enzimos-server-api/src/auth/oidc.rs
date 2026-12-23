//! Dashboard authorization code flow. Browser state, provider state and
//! subscriber identity are independent. Never attach by username or email.
use super::{ABSOLUTE_SECONDS, Admin, Client, IDLE_SECONDS, audit, session_cookie, sha256};
use crate::{
    AppState,
    error::{Error, Result},
    random, store,
};
use axum::{
    Json, Router,
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use enzimos_server_protocol::Role;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use url::Url;

const COOKIE: &str = "__Host-enzimos-oidc";
const TTL: i64 = 300;
const CALLBACK: &str = "/api/v1/auth/oidc/callback";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings/oidc", get(read).put(save))
        .route("/auth/oidc", get(available))
        .route("/auth/oidc/start", get(start))
        .route("/auth/oidc/callback", get(callback))
}

fn denied() -> Error {
    Error::forbidden(
        "Single sign-on could not be verified. Sign in locally or contact the administrator.",
    )
}
fn invalid() -> Error {
    Error::bad_request(
        "request-invalid",
        "Check the issuer, HTTPS origin, client, claim rules and account links.",
    )
}
#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    issuer: String,
    origin: String,
    client_id: String,
    secret: String,
    scopes: String,
    claim: String,
    admin_value: String,
    member_value: String,
    auto_create: bool,
    #[serde(default)]
    links: Vec<Link>,
}
#[derive(Deserialize, Serialize, Clone)]
struct Link {
    subject: String,
    account: String,
}

fn https(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if raw.len() > 2048
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host().is_none()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}
impl Config {
    fn validate(&self) -> Result<()> {
        let issuer = https(&self.issuer)?;
        if issuer.query().is_some()
            || https(&self.origin)?.origin().ascii_serialization() != self.origin
            || self.client_id.is_empty()
            || self.secret.is_empty()
            || self.claim.is_empty()
            || self.admin_value == self.member_value
            || self.links.len() > 128
            || self
                .links
                .iter()
                .any(|l| l.subject.is_empty() || !super::valid_name(&l.account))
            || !self.scopes.split_whitespace().any(|s| s == "openid")
            || self
                .scopes
                .split_whitespace()
                .any(|s| s == "offline_access")
            || (self.claim == "email" && self.admin_value.eq_ignore_ascii_case(&self.member_value))
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn redirect(&self) -> String {
        format!("{}{CALLBACK}", self.origin)
    }
    fn matches_host(&self, headers: &HeaderMap, uri: &axum::http::Uri) -> bool {
        uri.authority()
            .map(|a| a.as_str())
            .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()))
            .is_some_and(|host| format!("https://{host}").eq_ignore_ascii_case(&self.origin))
    }
    fn role(&self, claims: &Value) -> Result<Role> {
        if self.claim == "email" && claims["email_verified"] != true {
            return Err(denied());
        }
        let value = self.claim.split('.').fold(claims, |v, k| &v[k]);
        let has = |target: &str| {
            !target.is_empty()
                && (value.as_str() == Some(target)
                    || value
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(target))))
        };
        if has(&self.admin_value) {
            Ok(Role::Admin)
        } else if has(&self.member_value) {
            Ok(Role::Member)
        } else {
            Err(denied())
        }
    }
}
fn sealed(db: &rusqlite::Connection) -> Result<Option<Vec<u8>>> {
    Ok(db
        .query_row("SELECT sealed FROM oidc_config WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?)
}
async fn load(state: &AppState) -> Result<Option<(Config, [u8; 32])>> {
    let Some(bytes) = state.store.run(|db| sealed(db)).await? else {
        return Ok(None);
    };
    let config = state
        .sealer
        .open_sealed(&bytes)
        .and_then(|v| serde_json::from_slice(&v).ok())
        .ok_or_else(denied)?;
    Ok(Some((config, sha256(&bytes))))
}
async fn available(
    State(state): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Json<Value> {
    Json(
        json!({"enabled":load(&state).await.is_ok_and(|r|r.is_some_and(|(c,_)|c.matches_host(&headers,&uri))),
            "wayBack":super::way_back::enabled(&state).await.unwrap_or(true)}),
    )
}
async fn read(State(state): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let Some((mut c, _)) = load(&state).await? else {
        return Ok(Json(Value::Null));
    };
    c.secret.clear();
    Ok(Json(json!(c)))
}
async fn save(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    body: axum::body::Bytes,
) -> Result<StatusCode> {
    let config: Option<Config> = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let bytes = if let Some(c) = &config {
        c.validate()?;
        Some(
            state
                .sealer
                .seal(&serde_json::to_vec(c).map_err(|_| invalid())?),
        )
    } else {
        None
    };
    let now = state.now();
    let expired = state
        .store
        .run(move |db| {
            let tx = db.transaction()?;
            let hashes = tx
                .prepare("SELECT token_hash FROM sessions WHERE oidc_role IS NOT NULL")?
                .query_map([], |r| r.get::<_, [u8; 32]>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            tx.execute("DELETE FROM sessions WHERE oidc_role IS NOT NULL", [])?;
            tx.execute("DELETE FROM oidc_links WHERE automatic=0", [])?;
            tx.execute("DELETE FROM oidc_config", [])?;
            if let (Some(c), Some(bytes)) = (config, bytes) {
                for link in &c.links {
                    let owner = store::account_by_name(&tx, &link.account)?
                        .filter(|a| !a.disabled)
                        .ok_or_else(invalid)?;
                    tx.execute(
                        "INSERT INTO oidc_links VALUES(?1,?2,?3,0)",
                        params![c.issuer, link.subject, owner.id],
                    )
                    .map_err(|_| invalid())?;
                }
                tx.execute("INSERT INTO oidc_config VALUES(1,?1)", [bytes])?;
            }
            store::audit(
                &tx,
                now,
                Some(&admin.account.name),
                "oidc-configure",
                &client,
                "ok",
            )?;
            tx.commit()?;
            Ok(hashes)
        })
        .await?;
    state.oidc_flows.lock().expect("OIDC flows").clear();
    super::end_sessions(&state, &expired).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}
fn response<T: serde::de::DeserializeOwned>(mut r: ureq::http::Response<ureq::Body>) -> Result<T> {
    if !r.status().is_success() {
        return Err(denied());
    }
    let bytes = r
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_to_vec()
        .map_err(|_| denied())?;
    serde_json::from_slice(&bytes).map_err(|_| denied())
}
fn discover(issuer: &str) -> Result<Discovery> {
    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let d: Discovery = response(agent().get(&url).call().map_err(|_| denied())?)?;
    if d.issuer != issuer {
        return Err(denied());
    }
    for endpoint in [&d.authorization_endpoint, &d.token_endpoint, &d.jwks_uri] {
        https(endpoint)?;
    }
    Ok(d)
}

pub(crate) struct Flow {
    binding: [u8; 32],
    nonce: String,
    verifier: String,
    expires: i64,
    revision: [u8; 32],
    metadata: Discovery,
}
pub(crate) type Flows = HashMap<String, Flow>;
fn cookie(value: &str, age: i64) -> String {
    format!("{COOKIE}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={age}")
}
async fn start(
    State(state): State<AppState>,
    Client(client): Client,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response> {
    let now = state.now();
    state
        .access_limits
        .check(format!("oidc:{client}"), now, 20)?;
    let (c, revision) = load(&state)
        .await?
        .filter(|(c, _)| c.matches_host(&headers, &uri))
        .ok_or_else(denied)?;
    let issuer = c.issuer.clone();
    let Ok(Ok(d)) = tokio::task::spawn_blocking(move || discover(&issuer)).await else {
        audit(&state, None, "oidc-login", client, "provider-unavailable").await;
        return Ok(Redirect::to("/?sso=failed").into_response());
    };
    let mut url = https(&d.authorization_endpoint)?;
    let (id, bind, nonce, verifier) = (
        random::token(),
        random::token(),
        random::token(),
        random::token(),
    );
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", &c.client_id),
        ("redirect_uri", &c.redirect()),
        ("scope", &c.scopes),
        ("state", &id),
        ("nonce", &nonce),
        ("code_challenge_method", "S256"),
        (
            "code_challenge",
            &BASE64URL_NOPAD.encode(&sha256(verifier.as_bytes())),
        ),
    ]);
    let mut pending = state.oidc_flows.lock().expect("OIDC flows");
    pending.retain(|_, f| f.expires > now);
    if pending.len() >= 256 {
        return Err(Error::too_many(30));
    }
    pending.insert(
        id,
        Flow {
            binding: sha256(bind.as_bytes()),
            nonce,
            verifier,
            expires: now + TTL,
            revision,
            metadata: d,
        },
    );
    Ok((
        [(header::SET_COOKIE, cookie(&bind, TTL))],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: String,
    iss: Option<String>,
}
fn take(state: &AppState, q: &Callback, headers: &HeaderMap, revision: [u8; 32]) -> Result<Flow> {
    let binding = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| sha256(v.as_bytes()))
        .ok_or_else(denied)?;
    let mut pending = state.oidc_flows.lock().expect("OIDC flows");
    let f = pending.get(&q.state).ok_or_else(denied)?;
    if f.binding != binding
        || f.revision != revision
        || f.expires <= state.now()
        || q.code.is_empty()
        || q.code.len() > 8192
        || q.iss.as_ref().is_some_and(|v| v != &f.metadata.issuer)
    {
        return Err(denied());
    }
    pending.remove(&q.state).ok_or_else(denied)
}
fn verify(c: &Config, id_token: &str, keys: &Value, nonce: &str) -> Result<Value> {
    let header = jsonwebtoken::decode_header(id_token).map_err(|_| denied())?;
    let kid = header.kid.ok_or_else(denied)?;
    if header.alg != Algorithm::RS256 || kid.is_empty() {
        return Err(denied());
    }
    let mut matching = keys["keys"]
        .as_array()
        .ok_or_else(denied)?
        .iter()
        .filter(|k| k["kid"] == kid);
    let jwk = matching.next().ok_or_else(denied)?;
    if matching.next().is_some()
        || jwk["kty"] != "RSA"
        || (!jwk["use"].is_null() && jwk["use"] != "sig")
        || (!jwk["alg"].is_null() && jwk["alg"] != "RS256")
    {
        return Err(denied());
    }
    let key = DecodingKey::from_rsa_components(
        jwk["n"].as_str().ok_or_else(denied)?,
        jwk["e"].as_str().ok_or_else(denied)?,
    )
    .map_err(|_| denied())?;
    let mut policy = Validation::new(Algorithm::RS256);
    policy.set_issuer(&[&c.issuer]);
    policy.set_audience(&[&c.client_id]);
    policy.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    policy.validate_nbf = true;
    policy.leeway = 0;
    let claims = jsonwebtoken::decode::<Value>(id_token, &key, &policy)
        .map_err(|_| denied())?
        .claims;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    if claims["iss"] != c.issuer
        || claims["exp"].as_i64().is_none_or(|t| t <= now)
        || claims["nonce"] != nonce
        || claims["sub"]
            .as_str()
            .is_none_or(|v| v.is_empty() || v.len() > 255)
        || claims["iat"]
            .as_i64()
            .is_none_or(|t| t > now + 60 || t < now - TTL - 60)
        || ((claims.get("azp").is_some() || claims["aud"].as_array().is_some_and(|a| a.len() > 1))
            && claims["azp"] != c.client_id)
    {
        return Err(denied());
    }
    Ok(claims)
}

fn exchange(c: &Config, f: Flow, code: &str) -> Result<Value> {
    let agent = agent();
    let mut request = agent
        .post(&f.metadata.token_endpoint)
        .header("content-type", "application/x-www-form-urlencoded");
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs([
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &c.redirect()),
        ("code_verifier", &f.verifier),
    ]);
    let auth = f.metadata.token_endpoint_auth_methods_supported;
    if auth
        .as_ref()
        .is_none_or(|m| m.iter().any(|v| v == "client_secret_basic"))
    {
        let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        let creds = format!("{}:{}", enc(&c.client_id), enc(&c.secret));
        request = request.header(
            "Authorization",
            format!("Basic {}", BASE64.encode(creds.as_bytes())),
        );
    } else if auth.is_some_and(|m| m.iter().any(|v| v == "client_secret_post")) {
        form.append_pair("client_id", &c.client_id)
            .append_pair("client_secret", &c.secret);
    } else {
        return Err(denied());
    }
    let token: Value = response(
        request
            .send(form.finish().as_bytes())
            .map_err(|_| denied())?,
    )?;
    let keys: Value = response(
        agent
            .get(&f.metadata.jwks_uri)
            .call()
            .map_err(|_| denied())?,
    )?;
    verify(
        c,
        token["id_token"].as_str().ok_or_else(denied)?,
        &keys,
        &f.nonce,
    )
}

async fn finish(
    state: &AppState,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    q: Callback,
    client: String,
) -> Result<Response> {
    let (c, revision) = load(state)
        .await?
        .filter(|(c, _)| c.matches_host(headers, uri))
        .ok_or_else(denied)?;
    let f = take(state, &q, headers, revision)?;
    let (c, claims) =
        tokio::task::spawn_blocking(move || exchange(&c, f, &q.code).map(|claims| (c, claims)))
            .await
            .map_err(|_| denied())??;
    let role = c.role(&claims)?;
    let subject = claims["sub"].as_str().ok_or_else(denied)?.to_owned();
    let password = if c.auto_create {
        Some(state.hasher.hash(random::token()).await?)
    } else {
        None
    };
    let token = random::token();
    let hash = sha256(token.as_bytes());
    let now = state.now();
    let (expired, created) = state
        .store
        .run(move |db| {
            let tx = db.transaction()?;
            if sealed(&tx)?.is_none_or(|b| sha256(&b) != revision) {
                return Err(denied());
            }
            let link = tx
                .query_row(
                    "SELECT owner, automatic FROM oidc_links WHERE issuer=?1 AND subject=?2",
                    params![c.issuer, subject],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
                )
                .optional()?;
            let mut created = None;
            let (owner, automatic) = if let Some(row) = link {
                row
            } else {
                let password = password.ok_or_else(denied)?;
                // Never reuse a provider-supplied local name. Provisioned accounts
                // are local members with a discarded random password. Only the
                // federated session can acquire an elevated provider role.
                let name = format!(
                    "sso_{}",
                    data_encoding::HEXLOWER.encode(&random::bytes::<10>())
                );
                let id = store::insert_account(&tx, &name, Role::Member, &password, now)?;
                tx.execute(
                    "INSERT INTO oidc_links VALUES(?1,?2,?3,1)",
                    params![c.issuer, subject, id],
                )?;
                created = Some(name);
                (id, true)
            };
            let account = store::account_by_id(&tx, owner)?
                .filter(|a| !a.disabled)
                .ok_or_else(denied)?;
            let effective = if role == Role::Admin && (automatic || account.role == Role::Admin) {
                "admin"
            } else {
                "member"
            };
            let mut expired =
                store::expire_sessions(&tx, now - IDLE_SECONDS, now - ABSOLUTE_SECONDS)?;
            // A new sign-in re-evaluates role grants for this subject.
            let revoked = tx
                .prepare(
                    "DELETE FROM sessions WHERE account_id=?1 AND oidc_role!=?2
                 RETURNING token_hash",
                )?
                .query_map(params![owner, effective], |r| r.get::<_, [u8; 32]>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            expired.extend(revoked);
            store::insert_session(&tx, &hash, owner, &random::token(), now, &client)?;
            tx.execute(
                "UPDATE sessions SET oidc_role=?1 WHERE token_hash=?2",
                params![effective, &hash[..]],
            )?;
            store::audit(
                &tx,
                now,
                Some(&account.name),
                "oidc-login",
                &client,
                effective,
            )?;
            tx.commit()?;
            Ok((expired, created))
        })
        .await?;
    super::end_sessions(state, &expired).await;
    if let Some(name) = created {
        crate::accounts::ensure_share_login(state, &name).await;
    }
    Ok((
        axum::response::AppendHeaders([
            (header::SET_COOKIE, session_cookie(&token, ABSOLUTE_SECONDS)),
            (
                header::SET_COOKIE,
                cookie("", 0).parse().expect("static cookie"),
            ),
        ]),
        Redirect::to("/"),
    )
        .into_response())
}
async fn callback(
    State(state): State<AppState>,
    Client(client): Client,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    query: std::result::Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(q)) = query else {
        return Redirect::to("/?sso=failed").into_response();
    };
    match finish(&state, &headers, &uri, q, client.clone()).await {
        Ok(r) => r,
        Err(_) => {
            audit(&state, None, "oidc-login", client, "refused").await;
            Redirect::to("/?sso=failed").into_response()
        }
    }
}
