//! Configuration backups: the server's settings in one file, encrypted with
//! a passphrase the owner chooses, to set up a new system disk the way the
//! old one was. The file holds accounts (password hashes, two-step secrets
//! and share passwords), notification services with their secrets, and the
//! root service's part: pools, shares, schedules, the UPS and installed
//! apps. Files on the pools are not in it; they stay on the pools.
//!
//! Paired devices and linked servers are left out: their certificates were
//! made for the old system, so they pair again.
//!
//! The format: `ENZSCFG1`, a 16-byte salt, a 24-byte nonce, then the JSON
//! sealed with XChaCha20-Poly1305 under an Argon2id key of the passphrase
//! (64 MiB, 3 passes). The header is authenticated too.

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
const VERSION: u64 = 1;
/// Uploads are small: settings, not files.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MIN_PASSPHRASE: usize = 12;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings/config-backup", post(download))
        .route("/setup/restore", post(restore))
}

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

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "server".into())
}

/// The API's part: accounts, settings and notification services.
fn export_api(
    conn: &rusqlite::Connection,
    open: impl Fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<Value> {
    let mut accounts = Vec::new();
    let mut statement = conn.prepare(
        "SELECT id, name, role, password_hash, totp_secret, disabled, created_at, share_password_sealed, share_password_at FROM accounts ORDER BY id",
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
            .filter_map(|c| c.ok().map(|c| BASE64.encode(&c)))
            .collect();
        accounts.push(json!({
            "name": row.get::<_, String>(1)?,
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
        .prepare("SELECT key, value FROM settings ORDER BY key")?
        .query_map([], |r| {
            Ok(json!({ "key": r.get::<_, String>(0)?, "value": r.get::<_, String>(1)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let agents: Vec<Value> = conn
        .prepare("SELECT name, kind, enabled, min_level, events, config FROM notification_agents ORDER BY id")?
        .query_map([], |r| {
            Ok(json!({
                "name": r.get::<_, String>(0)?,
                "kind": r.get::<_, String>(1)?,
                "enabled": r.get::<_, i64>(2)? != 0,
                "minLevel": r.get::<_, String>(3)?,
                "events": r.get::<_, String>(4)?,
                "config": r.get::<_, String>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "accounts": accounts, "settings": settings, "agents": agents }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadRequest {
    passphrase: String,
    current_password: String,
}

/// `POST /api/v1/settings/config-backup`: the encrypted backup file. Asks
/// for the administrator's password again, since the file holds every
/// account's sign-in.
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
    let system: Value = state.system.call(Call::ExportConfig).await?;
    let sealer = state.sealer.clone();
    let api = state
        .store
        .run(move |conn| export_api(conn, |s| sealer.open_sealed(s)))
        .await?;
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
    let passphrase = req.passphrase;
    let file =
        tokio::task::spawn_blocking(move || encrypt(&passphrase, bundle.to_string().as_bytes()))
            .await
            .map_err(Error::internal)??;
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
}

/// What a backup holds, for the owner to check before restoring.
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
        "pools": names(&bundle["system"]["storage"]["pools"], "name"),
        "shares": names(&bundle["system"]["storage"]["shares"], "name"),
        "apps": names(&bundle["system"]["apps"], "name"),
        "notifications": names(&bundle["api"]["agents"], "name"),
        "ups": bundle["system"]["ups"]["mode"],
    })
}

/// A restored account: its id, name and share password.
type Restored = (i64, String, Option<String>);

/// Writes the API's part into an empty database. Returns each account's id,
/// name and share password, or `None` when the server got an account first.
fn import_api(
    conn: &mut rusqlite::Connection,
    api: &Value,
    now: i64,
) -> Result<Option<Vec<Restored>>> {
    let tx = conn.transaction()?;
    if store::account_count(&tx)? > 0 {
        return Ok(None);
    }
    let mut out = Vec::new();
    for a in api["accounts"].as_array().into_iter().flatten() {
        let name = a["name"].as_str().unwrap_or_default();
        let role = a["role"].as_str().unwrap_or_default();
        let hash = a["passwordHash"].as_str().unwrap_or_default();
        if !crate::auth::valid_name(name)
            || !["admin", "member"].contains(&role)
            || !hash.starts_with("$argon2")
        {
            return Err(Error::bad_request(
                "backup-invalid",
                "an account in the backup is malformed",
            ));
        }
        let totp = a["totpSecret"]
            .as_str()
            .and_then(|t| BASE64.decode(t.as_bytes()).ok());
        tx.execute(
            "INSERT INTO accounts (name, role, password_hash, totp_secret, disabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![name, role, hash, totp, a["disabled"] == true, a["createdAt"].as_i64().unwrap_or(now)],
        )?;
        let id = tx.last_insert_rowid();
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
    for s in api["settings"].as_array().into_iter().flatten() {
        if let (Some(k), Some(v)) = (s["key"].as_str(), s["value"].as_str()) {
            tx.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }
    }
    for g in api["agents"].as_array().into_iter().flatten() {
        tx.execute(
            "INSERT INTO notification_agents (name, kind, enabled, min_level, events, config) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                g["name"].as_str().unwrap_or_default(),
                g["kind"].as_str().unwrap_or_default(),
                g["enabled"] == true,
                g["minLevel"].as_str().unwrap_or("warning"),
                g["events"].as_str().unwrap_or("[]"),
                g["config"].as_str().unwrap_or("{}"),
            ],
        )?;
    }
    tx.commit()?;
    Ok(Some(out))
}

/// `POST /api/v1/setup/restore`: instead of creating the first account,
/// sets the server up from a configuration backup. With `apply: false` it
/// only reads the backup and says what it holds.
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
    let expected = state.setup_token.lock().expect("setup token lock").clone();
    let Some(expected) = expected else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already-set-up",
            "the server already has an administrator",
        ));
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
    if bundle["version"].as_u64() != Some(VERSION) {
        return Err(Error::bad_request(
            "backup-newer",
            "this backup is from a newer version of enzimOS Server",
        ));
    }
    if !req.apply {
        let mut out = summary(&bundle);
        // Which pools' disks are connected, so the owner can connect the
        // rest before restoring.
        if let Ok(states) = state
            .system
            .call(Call::Query {
                name: "restore-pools".into(),
                params: json!({ "pools": bundle["system"]["storage"]["pools"] }),
            })
            .await
        {
            out["poolStates"] = states;
        }
        return Ok(Json(out));
    }
    let empty = state.store.run(|conn| store::account_count(conn)).await? == 0;
    if !empty {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already-set-up",
            "the server already has an administrator",
        ));
    }
    let report = state
        .system
        .call(Call::RestoreConfig {
            bundle: bundle["system"].clone(),
        })
        .await?;
    let api = bundle["api"].clone();
    let accounts = state
        .store
        .run(move |conn| import_api(conn, &api, now))
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "already-set-up",
                "the server already has an administrator",
            )
        })?;
    state.finish_setup();
    for (id, name, share) in &accounts {
        crate::accounts::ensure_share_login(&state, name).await;
        if share.is_some()
            && let Err(e) =
                crate::accounts::apply_share_password(&state, *id, name, share.clone()).await
        {
            tracing::warn!(name, code = e.code, "share password not restored");
        }
    }
    audit(&state, None, "config-restore", client, "ok").await;
    Ok(Json(json!({
        "accounts": accounts.iter().map(|(_, n, _)| n).collect::<Vec<_>>(),
        "system": report,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
