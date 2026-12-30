//! Configuration backups: the server's settings in one file, encrypted with a passphrase the
//! owner chooses, to set up a new system disk the way the old one was. The file holds accounts
//! (password hashes, two-step secrets and share passwords), notification services with their
//! secrets, and the root service's part: pools, shares, schedules, the UPS and installed apps.
//! Files on the pools are not in it; they stay on the pools.

use argon2::{Algorithm, Argon2, Params, Version};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use data_encoding::BASE64;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::system::Call;
use crate::{AppState, random, store};

const MAGIC: &[u8; 8] = b"ENZSCFG1";
const SALT: usize = 16;
const NONCE: usize = 24;
const FORMAT: &str = "enzimos-server-config";
/// Every version from 1 on must stay readable for good: a backup can be the
/// only copy of the settings.
const VERSION: u64 = 1;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const MIN_PASSPHRASE: usize = 12;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings/config-backup", post(download))
        .route(
            "/settings/restore-status",
            axum::routing::get(restore_status),
        )
        // The file comes as base64 inside JSON: a third larger, plus room.
        .route(
            "/setup/restore",
            post(restore).layer(axum::extract::DefaultBodyLimit::max(REQUEST_BYTES)),
        )
        .route("/setup/restore/abandon", post(abandon))
}

/// The largest restore request: [`MAX_BYTES`] of backup in base64 and the rest of the JSON.
pub const REQUEST_BYTES: usize = MAX_BYTES / 3 * 4 + 64 * 1024;

fn key(passphrase: &str, salt: &[u8]) -> Result<XChaCha20Poly1305> {
    let params = Params::new(64 * 1024, 3, 1, Some(32)).map_err(Error::internal)?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(Error::internal)?;
    XChaCha20Poly1305::new_from_slice(&key).map_err(Error::internal)
}

pub fn encrypt(passphrase: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let salt = random::bytes::<SALT>();
    let nonce = random::bytes::<NONCE>();
    let mut out = Vec::with_capacity(MAGIC.len() + SALT + NONCE + plain.len() + 16);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    let sealed = key(passphrase, &salt)?
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: &out,
            },
        )
        .map_err(Error::internal)?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn unreadable() -> Error {
    Error::bad_request(
        "backup-unreadable",
        "the passphrase is wrong, or this is not a configuration backup",
    )
}

pub fn decrypt(passphrase: &str, data: &[u8]) -> Result<Vec<u8>> {
    let header = MAGIC.len() + SALT + NONCE;
    if data.len() <= header || &data[..MAGIC.len()] != MAGIC {
        return Err(unreadable());
    }
    let salt = &data[MAGIC.len()..MAGIC.len() + SALT];
    let nonce = &data[MAGIC.len() + SALT..header];
    key(passphrase, salt)?
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: &data[header..],
                aad: &data[..header],
            },
        )
        .map_err(|_| unreadable())
}

pub(crate) fn hostname() -> String {
    Some(crate::hostname())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "server".into())
}

fn export_api(
    conn: &rusqlite::Connection,
    open: impl Fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<Value> {
    let mut accounts = Vec::new();
    let mut statement = conn.prepare(
        "SELECT id, name, role, password_hash, totp_secret, disabled, created_at, share_password_sealed, share_password_at, uid128 FROM accounts ORDER BY id",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let totp: Option<Vec<u8>> = row.get(4)?;
        let share: Option<Vec<u8>> = row.get(7)?;
        let mut codes =
            conn.prepare("SELECT code_hash FROM recovery_codes WHERE account_id = ?1")?;
        let codes: Vec<String> = codes
            .query_map([id], |r| r.get::<_, Vec<u8>>(0))?
            .map(|c| c.map(|c| BASE64.encode(&c)))
            .collect::<rusqlite::Result<_>>()?;
        accounts.push(json!({
            "name": row.get::<_, String>(1)?,
            "uid":row.get::<_,String>(9)?,
            "locale": store::setting(conn,&format!("locale:{}",row.get::<_,String>(9)?))?,
            "role": row.get::<_, String>(2)?,
            "passwordHash": row.get::<_, String>(3)?,
            "totpSecret": totp.map(|t| BASE64.encode(&t)),
            "disabled": row.get::<_, i64>(5)? != 0,
            "createdAt": row.get::<_, i64>(6)?,
            "sharePassword": share.as_deref().and_then(&open).map(|p| String::from_utf8_lossy(&p).into_owned()),
            "sharePasswordAt": row.get::<_, Option<i64>>(8)?,
            "recoveryCodes": codes,
        }));
    }
    let settings: Vec<Value> = conn
        .prepare("SELECT key, value FROM settings WHERE key NOT LIKE 'locale:%' AND key NOT IN ('update-install-at', 'last-config-backup', 'agents-enabled') ORDER BY key")?
        .query_map([], |r| {
            Ok(json!({ "key": r.get::<_, String>(0)?, "value": r.get::<_, String>(1)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare(
        "SELECT name, kind, enabled, allow_local_network, min_level, events, config, sealed_secrets FROM notification_agents ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut agents: Vec<Value> = Vec::new();
    while let Some(r) = rows.next()? {
        let mut config: serde_json::Map<String, Value> =
            serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default();
        let sealed: Vec<u8> = r.get(7)?;
        if !sealed.is_empty() {
            let plain = open(&sealed).ok_or_else(|| {
                Error::internal("notification agent secrets failed to decrypt during backup")
            })?;
            let secrets: serde_json::Map<String, Value> =
                serde_json::from_slice(&plain).map_err(|_| {
                    Error::internal("notification agent secrets are corrupted during backup")
                })?;
            for (k, v) in secrets {
                config.insert(k, v);
            }
        }
        agents.push(json!({
            "name": r.get::<_, String>(0)?,
            "kind": r.get::<_, String>(1)?,
            "enabled": r.get::<_, i64>(2)? != 0,
            "allowLocalNetwork": r.get::<_, i64>(3)? != 0,
            "minLevel": r.get::<_, String>(4)?,
            "events": r.get::<_, String>(5)?,
            "config": serde_json::to_string(&config).unwrap_or_else(|_| "{}".into()),
        }));
    }
    Ok(json!({ "accounts": accounts, "settings": settings, "agents": agents }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadRequest {
    passphrase: String,
    current_password: String,
}

/// `GET /api/v1/settings/restore-status`: how the apps from a restored settings backup are coming
/// back (`queued`, `running` or `failed: why`), or null when no backup was restored.
async fn restore_status(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>> {
    Ok(Json(state.system.query("restore-status").await?))
}

// Accounts and logins are read separately. Never issue a backup that will
// be rejected at restore, even if an account changed between the two reads.
fn check_logins(api: &Value, system: &Value) -> Result<()> {
    fn names(rows: &Value) -> Vec<&str> {
        let mut names: Vec<_> = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["name"].as_str())
            .collect();
        names.sort_unstable();
        names
    }
    if names(&api["accounts"]) != names(&system["users"]) {
        return Err(Error::bad_request(
            "backup-invalid",
            "the backup's accounts and server logins don't match".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) async fn export_file(state: &AppState, passphrase: String) -> Result<Vec<u8>> {
    export_with_warnings(state, passphrase)
        .await
        .map(|(file, _)| file)
}

async fn export_with_warnings(
    state: &AppState,
    passphrase: String,
) -> Result<(Vec<u8>, Vec<String>)> {
    let mut system: Value = state.system.call(Call::ExportConfig).await?;
    let sealer = state.sealer.clone();
    let mut api = state
        .store
        .run(move |conn| export_api(conn, |s| sealer.open_sealed(s)))
        .await?;
    check_logins(&api, &system)?;
    let mut skipped = Vec::<String>::new();
    if let Some(mut smart) = system.as_object_mut().and_then(|o| o.remove("smartPools")) {
        skipped = serde_json::from_value(smart["skipped"].take()).map_err(Error::internal)?;
        api["smartPools"] = smart["pools"].take();
        api["skippedSmartPools"] = json!(skipped);
    }
    let server = hostname();
    let now = state.now();
    let bundle = json!({
        "format": FORMAT,
        "version": VERSION,
        "server": server,
        "createdAt": now,
        "api": api,
        "system": system,
    });
    let file =
        tokio::task::spawn_blocking(move || encrypt(&passphrase, bundle.to_string().as_bytes()))
            .await
            .map_err(Error::internal)??;
    if file.len() > MAX_BYTES {
        return Err(Error::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "backup-too-large",
            "the settings are larger than a backup can restore",
        ));
    }
    Ok((file, skipped))
}

/// `POST /api/v1/settings/config-backup`: the encrypted backup file. Asks for the administrator's
/// password again, since the file holds every account's sign-in.
async fn download(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(req): Json<DownloadRequest>,
) -> Result<Response> {
    if req.passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(Error::bad_request(
            "passphrase-short",
            "use a passphrase of at least 12 characters",
        ));
    }
    crate::auth::confirm_password(&state, &admin, &client, req.current_password).await?;
    let (file, skipped) = export_with_warnings(&state, req.passphrase).await?;
    let now = state.now();
    state
        .store
        .run(move |conn| {
            crate::store::set_setting(conn, "last-config-backup", Some(&now.to_string()))
        })
        .await?;
    let server = hostname();
    audit(
        &state,
        Some(admin.account.name),
        "config-backup",
        client,
        "ok",
    )
    .await;
    let date = jiff::Timestamp::from_second(now)
        .map(|t| t.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let mut response = file.into_response();
    let h = response.headers_mut();
    if !skipped.is_empty() {
        let names = BASE64.encode(json!(skipped).to_string().as_bytes());
        h.insert(
            "x-skipped-smart-pools",
            HeaderValue::from_str(&names).map_err(Error::internal)?,
        );
    }
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"{server}-settings-{date}.enzimos-backup\""
        ))
        .map_err(Error::internal)?,
    );
    Ok(response)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreRequest {
    setup_token: String,
    passphrase: String,
    /// The backup file, base64.
    data: String,
    /// Without it, only says what the backup holds.
    #[serde(default)]
    apply: bool,
    /// Pools last used by another system (the old system disk) that may be imported.
    #[serde(default)]
    approve: Vec<String>,
}

pub fn validate_api(api: &Value, system: &Value) -> Result<()> {
    let invalid = |what: &str| Error::bad_request("backup-invalid", what.to_owned());
    let accounts = api["accounts"]
        .as_array()
        .ok_or_else(|| invalid("no accounts"))?;
    let mut names: Vec<&str> = Vec::new();
    for a in accounts {
        let name = a["name"].as_str().unwrap_or_default();
        let role = a["role"].as_str().unwrap_or_default();
        let hash = a["passwordHash"].as_str().unwrap_or_default();
        if !crate::auth::valid_name(name)
            || !["admin", "member"].contains(&role)
            || !usable_hash(hash)
            || names.contains(&name)
        {
            return Err(invalid("an account in the backup is malformed"));
        }
        // A second factor or recovery code that can't be read would be
        // dropped silently; the account would lose it.
        if a["totpSecret"].as_str().is_some_and(|t| {
            BASE64
                .decode(t.as_bytes())
                .map_or(true, |k| !(10..=64).contains(&k.len()))
        }) || !a["totpSecret"].is_null() && !a["totpSecret"].is_string()
        {
            return Err(invalid("an account's two-step sign-in is malformed"));
        }
        if a["recoveryCodes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| {
                c.as_str()
                    .is_none_or(|c| BASE64.decode(c.as_bytes()).is_err())
            })
        {
            return Err(invalid("an account's recovery codes are malformed"));
        }
        if a["sharePassword"]
            .as_str()
            .is_some_and(|p| p.len() > 1024 || p.contains(['\n', '\r', '\0']))
        {
            return Err(invalid("an account's share password is malformed"));
        }
        names.push(name);
    }
    if !accounts
        .iter()
        .any(|a| a["role"] == "admin" && a["disabled"] != true)
    {
        return Err(invalid("the backup has no administrator"));
    }
    check_logins(api, system)?;
    for g in api["agents"].as_array().into_iter().flatten() {
        let kind = g["kind"].as_str().unwrap_or_default();
        let config: Option<serde_json::Map<String, Value>> =
            serde_json::from_str(g["config"].as_str().unwrap_or_default()).ok();
        let events: Option<Vec<String>> =
            serde_json::from_str(g["events"].as_str().unwrap_or_default()).ok();
        if !enzimos_server_protocol::AGENT_KINDS.contains(&kind)
            || config.is_none()
            || events.is_none()
        {
            return Err(invalid("a notification service in the backup is malformed"));
        }
    }
    Ok(())
}

pub fn summary(bundle: &Value) -> Value {
    let names = |v: &Value, key: &str| -> Vec<Value> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|x| x[key].clone())
            .collect()
    };
    json!({
        "server": bundle["server"],
        "createdAt": bundle["createdAt"],
        "accounts": bundle["api"]["accounts"].as_array().into_iter().flatten()
            .map(|a| json!({ "name": a["name"], "role": a["role"] })).collect::<Vec<_>>(),
        "skippedSmartPools": bundle["api"]["skippedSmartPools"].as_array().cloned().unwrap_or_default(),
        "smartPools": names(&bundle["api"]["smartPools"], "name"),
        "pools": names(&bundle["system"]["storage"]["pools"], "name"),
        "shares": names(&bundle["system"]["storage"]["shares"], "name"),
        "apps": names(&bundle["system"]["apps"], "name"),
        "notifications": names(&bundle["api"]["agents"], "name"),
        "ups": bundle["system"]["ups"]["mode"],
    })
}

type Restored = (i64, String, Option<String>);

/// Writes the API's part into an empty database. Returns each account's id,
/// name and share password, or `None` when the server got an account first.
fn import_api(
    conn: &mut rusqlite::Connection,
    api: &Value,
    now: i64,
    restore_id: &str,
    sealer: &crate::seal::Sealer,
) -> Result<Option<Vec<Restored>>> {
    let tx = conn.transaction()?;
    if store::account_count(&tx)? > 0 {
        // The same restore, cut off after this step: carry on with it.
        if store::setting(&tx, RESTORE_ID)?.as_deref() == Some(restore_id) {
            let mut out = Vec::new();
            for a in api["accounts"].as_array().into_iter().flatten() {
                let name = a["name"].as_str().unwrap_or_default();
                if let Some(row) = store::account_by_name(&tx, name)? {
                    out.push((
                        row.id,
                        name.to_owned(),
                        a["sharePassword"].as_str().map(String::from),
                    ));
                }
            }
            return Ok(Some(out));
        }
        return Ok(None);
    }
    let mut out = Vec::new();
    for a in api["accounts"].as_array().into_iter().flatten() {
        let name = a["name"].as_str().unwrap_or_default();
        let role = a["role"].as_str().unwrap_or_default();
        let hash = a["passwordHash"].as_str().unwrap_or_default();
        if !crate::auth::valid_name(name)
            || !["admin", "member"].contains(&role)
            || !argon2::PasswordHash::new(hash).is_ok_and(|h| h.algorithm.as_str() == "argon2id")
        {
            return Err(Error::bad_request(
                "backup-invalid",
                "an account in the backup is malformed",
            ));
        }
        let totp = a["totpSecret"]
            .as_str()
            .and_then(|t| BASE64.decode(t.as_bytes()).ok());
        let uid = store::new_account_uid();
        tx.execute(
            "INSERT INTO accounts (name, role, password_hash, totp_secret, disabled, created_at, uid128) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![name, role, hash, totp, a["disabled"] == true, a["createdAt"].as_i64().unwrap_or(now), uid],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(locale) = a["locale"]
            .as_str()
            .filter(|v| crate::settings::supported_locale(v))
        {
            store::set_setting(&tx, &format!("locale:{uid}"), Some(locale))?;
        }
        // Kept sealed with the account, so a restore cut off after this
        // step can still give it its share login.
        if let Some(share) = a["sharePassword"].as_str() {
            store::set_share_password_at(&tx, id, Some(now), Some(&sealer.seal(share.as_bytes())))?;
        }
        for code in a["recoveryCodes"].as_array().into_iter().flatten() {
            if let Some(hash) = code.as_str().and_then(|c| BASE64.decode(c.as_bytes()).ok()) {
                tx.execute(
                    "INSERT OR IGNORE INTO recovery_codes (account_id, code_hash) VALUES (?1, ?2)",
                    params![id, hash],
                )?;
            }
        }
        out.push((
            id,
            name.to_owned(),
            a["sharePassword"].as_str().map(String::from),
        ));
    }
    if !out.iter().any(|(_, name, _)| {
        api["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|a| a["name"] == name.as_str() && a["role"] == "admin" && a["disabled"] != true)
    }) {
        return Err(Error::bad_request(
            "backup-invalid",
            "the backup has no administrator",
        ));
    }
    crate::smart_restore::stage(&tx, api)?;
    for s in api["settings"].as_array().into_iter().flatten() {
        if let (Some(k), Some(v)) = (s["key"].as_str(), s["value"].as_str()) {
            if k.starts_with("locale:")
                || matches!(
                    k,
                    "update-install-at" | "last-config-backup" | "agents-enabled"
                )
            {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }
    }
    for g in api["agents"].as_array().into_iter().flatten() {
        let kind = g["kind"].as_str().unwrap_or_default();
        let full_config: serde_json::Map<String, Value> =
            serde_json::from_str(g["config"].as_str().unwrap_or("{}")).unwrap_or_default();
        let (public_json, sealed_secrets) =
            crate::alerts::split_and_seal_config(kind, &full_config, sealer);
        tx.execute(
            "INSERT INTO notification_agents (name, kind, enabled, allow_local_network, min_level, events, config, sealed_secrets) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                g["name"].as_str().unwrap_or_default(),
                kind,
                g["enabled"] == true,
                g["allowLocalNetwork"] == true,
                g["minLevel"].as_str().unwrap_or("warning"),
                g["events"].as_str().unwrap_or("[]"),
                public_json,
                sealed_secrets,
            ],
        )?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        params![RESTORE_ID, restore_id],
    )?;
    tx.commit()?;
    Ok(Some(out))
}

/// [`validate_api`] away from the request threads and within the limit
/// sign-ins share: it runs the password verifier once per account.
async fn checked_accounts(state: &AppState, bundle: &Value) -> Result<()> {
    let (api, system) = (bundle["api"].clone(), bundle["system"].clone());
    state
        .hasher
        .limited(move || validate_api(&api, &system))
        .await?
}

/// An argon2id hash in full PHC form, with its salt and output: one the
/// server can check a password against.
fn usable_hash(hash: &str) -> bool {
    use argon2::password_hash::{Error as HashError, PasswordVerifier};
    let Ok(parsed) = argon2::PasswordHash::new(hash) else {
        return false;
    };
    let complete = parsed.algorithm.as_str() == "argon2id"
        && parsed.salt.is_some()
        && parsed.hash.is_some_and(|o| o.len() >= 16);
    // Costs a sign-in could pay; checking more would let a backup make the server do the work.
    let bounded = Params::try_from(&parsed)
        .is_ok_and(|p| p.m_cost() <= 1 << 20 && p.t_cost() <= 16 && p.p_cost() <= 16);
    // Sign-in's own verifier, which takes the version and costs from the
    // hash: a yes or a "wrong password" means it can check passwords.
    complete
        && bounded
        && matches!(
            Argon2::default().verify_password(b"not the password", &parsed),
            Ok(()) | Err(HashError::Password)
        )
}

/// The settings key that records which restore made the accounts.
const RESTORE_ID: &str = "restore_id";

/// `POST /api/v1/setup/restore`: instead of creating the first account, sets the server up from a
/// configuration backup. With `apply: false` it only reads the backup and says what it holds.
async fn restore(
    State(state): State<AppState>,
    Client(client): Client,
    Json(req): Json<RestoreRequest>,
) -> Result<Json<Value>> {
    let keys = vec![format!("client:{client}"), "setup".to_owned()];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let Some(expected) = state.current_setup_token() else {
        return Err(no_setup_code(&state));
    };
    if !bool::from(req.setup_token.trim().as_bytes().ct_eq(expected.as_bytes())) {
        state.limiter.fail(&keys, now);
        audit(&state, None, "config-restore", client, "wrong-token").await;
        return Err(Error::forbidden("wrong setup code"));
    }
    let data = BASE64
        .decode(req.data.trim().as_bytes())
        .ok()
        .filter(|d| d.len() <= MAX_BYTES)
        .ok_or_else(unreadable)?;
    let passphrase = req.passphrase;
    let plain = tokio::task::spawn_blocking(move || decrypt(&passphrase, &data))
        .await
        .map_err(Error::internal)?;
    let plain = match plain {
        Ok(p) => p,
        Err(e) => {
            state.limiter.fail(&keys, now);
            return Err(e);
        }
    };
    let bundle: Value = serde_json::from_slice(&plain).map_err(|_| unreadable())?;
    if bundle["format"] != FORMAT {
        return Err(unreadable());
    }
    match bundle["version"].as_u64() {
        Some(1..=VERSION) => {}
        Some(n) if n > VERSION => {
            return Err(Error::bad_request(
                "backup-newer",
                "This backup was made by a newer version of enzimOS Server. Update this server first.",
            ));
        }
        _ => return Err(unreadable()),
    }
    let code = req.setup_token.trim().to_owned();
    if !req.apply {
        checked_accounts(&state, &bundle).await?;
        let mut out = summary(&bundle);
        // The root service checks its part the same way it will restore it:
        // what comes back, and which pools' disks are connected.
        let checked = state
            .system
            .call(Call::Query {
                name: "restore-check".into(),
                params: json!({ "bundle": bundle["system"], "code": code }),
            })
            .await?;
        out["poolStates"] = checked["poolStates"].clone();
        out["appsWaiting"] = checked["appsWaiting"].clone();
        return Ok(Json(out));
    }
    checked_accounts(&state, &bundle).await?;
    let reserved = state.reserve_setup().ok_or_else(|| {
        Error::new(
            StatusCode::CONFLICT,
            "restore-running",
            "a settings backup is being restored",
        )
    })?;
    reconcile_accounts(&state).await?;
    // Its own task holding the slot until the restore is settled, so a
    // request dropped half way doesn't leave it between the stores.
    let work = {
        let state = state.clone();
        tokio::spawn(async move {
            let _reserved = reserved;
            apply_restore(&state, &bundle, &code, req.approve, now).await
        })
    };
    let (accounts, report, finished) = work.await.map_err(Error::internal)??;
    audit(&state, None, "config-restore", client, "ok").await;
    Ok(Json(json!({
        "accounts": accounts,
        "system": report,
        "apps": finished["apps"],
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AbandonRequest {
    setup_token: String,
}

/// `POST /api/v1/setup/restore/abandon`: discards a restore that didn't
/// finish, so the server can be set up afresh. Needs the console's code.
async fn abandon(
    State(state): State<AppState>,
    Client(client): Client,
    Json(req): Json<AbandonRequest>,
) -> Result<Json<Value>> {
    let keys = vec![format!("client:{client}"), "setup".to_owned()];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let Some(expected) = state.current_setup_token() else {
        return Err(no_setup_code(&state));
    };
    if !bool::from(req.setup_token.trim().as_bytes().ct_eq(expected.as_bytes())) {
        state.limiter.fail(&keys, now);
        return Err(Error::forbidden("wrong setup code"));
    }
    let _reserved = state.reserve_setup().ok_or_else(|| {
        Error::new(
            StatusCode::CONFLICT,
            "restore-running",
            "a settings backup is being restored",
        )
    })?;
    reconcile_accounts(&state).await?;
    state
        .system
        .call(Call::AbandonRestore {
            code: req.setup_token.trim().to_owned(),
        })
        .await?;
    audit(&state, None, "config-restore-abandon", client, "ok").await;
    Ok(Json(json!({ "abandoned": true })))
}

/// Both phases in order: the root service's storage, the accounts here with
/// their share passwords, then shares and apps; setup ends last. A retry
/// with the same backup, or a restart, resumes where it stopped.
async fn apply_restore(
    state: &AppState,
    bundle: &Value,
    code: &str,
    approve: Vec<String>,
    now: i64,
) -> Result<(Vec<String>, Value, Value)> {
    // The root service's part carries the digest of this one, so the
    // restore it records stands for both halves.
    let mut system = bundle["system"].clone();
    system["apiSha256"] = Value::String(sha256_hex(bundle["api"].to_string().as_bytes()));
    let report = state
        .system
        .call(Call::RestoreConfig {
            bundle: system,
            code: code.to_owned(),
            approve,
        })
        .await?;
    let id = report["id"].as_str().unwrap_or_default().to_owned();
    let api = bundle["api"].clone();
    let restore_id = id.clone();
    let sealer = state.sealer.clone();
    let accounts = state
        .store
        .run(move |conn| import_api(conn, &api, now, &restore_id, &sealer))
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "already-set-up",
                "the server already has an administrator",
            )
        })?;
    let finished = complete_restore(state, &id).await?;
    Ok((
        accounts.into_iter().map(|(_, n, _)| n).collect(),
        report,
        finished,
    ))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Before a restore or a discard: accounts already in the database (an
/// earlier setup or restore that finished after its request went away)
/// mean the server is set up; that is settled, and nothing else happens.
async fn reconcile_accounts(state: &AppState) -> Result<()> {
    let count = state.store.run(|conn| store::account_count(conn)).await?;
    if count == 0 {
        return Ok(());
    }
    state.finish_setup();
    crate::spawn_setup_guard(state.clone());
    Err(Error::new(
        StatusCode::CONFLICT,
        "already-set-up",
        "the server already has an administrator",
    ))
}

/// Why setup can't start: done already, or the root service hasn't given
/// the console its code yet.
pub(crate) fn no_setup_code(state: &AppState) -> Error {
    if state.is_configured() {
        Error::new(
            StatusCode::CONFLICT,
            "already-set-up",
            "the server already has an administrator",
        )
    } else {
        Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "setup-not-ready",
            "the setup code isn't ready yet; try again in a moment",
        )
    }
}

/// The settings key set once a restore's last step is done.
const RESTORE_DONE: &str = "restore_done";

/// After the accounts are in: their share logins from the sealed share
/// passwords, then the root service's second phase, then setup ends.
async fn complete_restore(state: &AppState, id: &str) -> Result<Value> {
    let accounts = state.store.run(|conn| store::accounts(conn)).await?;
    for a in &accounts {
        crate::accounts::ensure_share_login(state, &a.name).await;
        if let Some(plain) = a
            .share_password_sealed
            .as_deref()
            .and_then(|s| state.sealer.open_sealed(s))
            .and_then(|p| String::from_utf8(p).ok())
        {
            state
                .system
                .call(Call::SetShareUser {
                    name: a.name.clone(),
                    password: plain,
                })
                .await?;
        }
    }
    let finished = state
        .system
        .call(Call::RestoreFinish { id: id.to_owned() })
        .await?;
    let done = id.to_owned();
    state
        .store
        .run(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![RESTORE_DONE, done],
            )?;
            Ok(())
        })
        .await?;
    state.finish_setup();
    state.system.call(Call::CloseSetup).await?;
    Ok(finished)
}

/// At start and after setup: once accounts exist, a restore cut off after
/// its accounts were written is finished, and setup is closed on the root
/// side. Nothing to do on a server without accounts.
pub async fn settle_setup(state: &AppState) -> Result<()> {
    let (count, started, done) = state
        .store
        .run(|conn| {
            Ok((
                store::account_count(conn)?,
                store::setting(conn, RESTORE_ID)?,
                store::setting(conn, RESTORE_DONE)?,
            ))
        })
        .await?;
    if count == 0 {
        return Ok(());
    }
    state.finish_setup();
    if let Some(id) = started.filter(|id| done.as_deref() != Some(id.as_str())) {
        complete_restore(state, &id).await?;
        return Ok(());
    }
    state.system.call(Call::CloseSetup).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA";

    #[test]
    fn a_backup_must_hold_usable_matching_accounts() {
        let account = |hash: &str| json!({"name": "anna", "role": "admin", "passwordHash": hash});
        let logins = json!({"users": [{"name": "anna", "uid": 20001}]});
        let check = |a: Value, system: &Value| validate_api(&json!({"accounts": [a]}), system);
        assert!(check(account(HASH), &logins).is_ok());
        for bad in [
            "$argon2",
            "$argon2id$v=19$x",
            "$2b$12$abcdefghijklmnopqrstuv",
            "$argon2i$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        ] {
            assert!(check(account(bad), &logins).is_err(), "{bad}");
        }
        let probe = {
            use argon2::password_hash::{PasswordHasher, SaltString};
            Argon2::default()
                .hash_password(
                    b"not the password",
                    &SaltString::encode_b64(b"somesalt12345678").unwrap(),
                )
                .unwrap()
                .to_string()
        };
        assert!(check(account(&probe), &logins).is_ok());
        let mut totp = account(HASH);
        totp["totpSecret"] = json!("not base64!");
        assert!(check(totp, &logins).is_err());
        let mut codes = account(HASH);
        codes["recoveryCodes"] = json!(["%%%"]);
        assert!(check(codes, &logins).is_err());
        assert!(check(account(HASH), &json!({"users": []})).is_err());
        let extra =
            json!({"users": [{"name": "anna", "uid": 20001}, {"name": "ben", "uid": 20002}]});
        assert!(check(account(HASH), &extra).is_err());
    }

    #[tokio::test]
    async fn a_restore_cut_off_after_the_accounts_finishes_at_the_next_start() {
        let system = std::sync::Arc::new(crate::system::FixedSystem::default());
        let state = AppState::for_tests(None).0.with_system(system.clone());
        system.set("restore-finish", json!({"apps": {}}));
        let api = json!({"accounts": [{"name": "anna", "role": "admin", "passwordHash": HASH, "sharePassword": "anna share password"}]});
        let sealer = state.sealer.clone();
        state
            .store
            .run(move |conn| import_api(conn, &api, 1, "r1", &sealer))
            .await
            .unwrap()
            .unwrap();
        settle_setup(&state).await.unwrap();
        let calls = system.calls();
        assert!(
            calls.contains(&Call::SetShareUser {
                name: "anna".into(),
                password: "anna share password".into()
            }),
            "{calls:?}"
        );
        let finish = calls
            .iter()
            .position(|c| *c == Call::RestoreFinish { id: "r1".into() });
        assert!(finish.is_some(), "{calls:?}");
        assert_eq!(calls.last(), Some(&Call::CloseSetup));
        settle_setup(&state).await.unwrap();
        let again = system.calls();
        assert_eq!(
            again
                .iter()
                .filter(|c| matches!(c, Call::RestoreFinish { .. }))
                .count(),
            1
        );
        assert_eq!(again.last(), Some(&Call::CloseSetup));
    }

    #[tokio::test]
    async fn one_restore_at_a_time_and_no_setup_meanwhile() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let state = AppState::for_tests(None).0;
        let bundle = json!({"format": FORMAT, "version": VERSION, "system": {"users": [{"name": "anna", "uid": 20001}]},
            "api": {"accounts": [{"name": "anna", "role": "admin", "passwordHash": HASH}]}});
        let file = encrypt("a long backup passphrase", bundle.to_string().as_bytes()).unwrap();
        state
            .restoring
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let post = |path: &str, body: Value| {
            Request::post(format!("/api/v1{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let code = |r: Response| async move {
            let status = r.status();
            let body = http_body_util::BodyExt::collect(r.into_body())
                .await
                .unwrap()
                .to_bytes();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            (status, body["code"].as_str().unwrap_or_default().to_owned())
        };
        let restore = post(
            "/setup/restore",
            json!({"setupToken": "test-setup-code",
            "passphrase": "a long backup passphrase", "data": BASE64.encode(&file), "apply": true}),
        );
        let r = crate::router(state.clone()).oneshot(restore).await.unwrap();
        assert_eq!(
            code(r).await,
            (StatusCode::CONFLICT, "restore-running".to_owned())
        );
        let setup = post(
            "/setup",
            json!({"setupToken": "test-setup-code", "name": "eve",
            "password": "a long enough password"}),
        );
        let r = crate::router(state.clone()).oneshot(setup).await.unwrap();
        assert_eq!(
            code(r).await,
            (StatusCode::CONFLICT, "restore-running".to_owned())
        );
    }

    #[test]
    fn a_backup_opens_only_with_its_passphrase() {
        let file = encrypt("correct horse battery", b"{\"a\":1}").unwrap();
        assert_eq!(&file[..8], MAGIC);
        assert_eq!(
            decrypt("correct horse battery", &file).unwrap(),
            b"{\"a\":1}"
        );
        assert_eq!(
            decrypt("wrong horse battery", &file).unwrap_err().code,
            "backup-unreadable"
        );
        let mut tampered = file.clone();
        tampered[10] ^= 1;
        assert!(decrypt("correct horse battery", &tampered).is_err());
        assert!(decrypt("correct horse battery", b"ENZSCFG1").is_err());
    }

    #[tokio::test]
    async fn export_api_fails_closed_on_tampered_agent_secrets() {
        let store = crate::store::Store::in_memory().unwrap();
        let sealer = crate::seal::Sealer::for_tests();
        let sealed = sealer.seal(br#"{"secret":"top-secret"}"#);
        let mut tampered = sealed;
        *tampered.last_mut().unwrap() ^= 1;
        store
            .run(move |conn| {
                conn.execute(
                    "INSERT INTO notification_agents (name, kind, enabled, allow_local_network, min_level, events, config, sealed_secrets) VALUES (?1, ?2, 1, 0, 'warning', '[\"disks\"]', ?3, ?4)",
                    params!["hook", "webhook", r#"{"url":"https://hook.example/a"}"#, tampered],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let res = store
            .run(move |conn| export_api(conn, |s| sealer.open_sealed(s)))
            .await;
        assert!(
            res.is_err(),
            "tampered sealed_secrets must fail export closed"
        );
    }
}
