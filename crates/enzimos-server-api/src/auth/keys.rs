//! Deliberately allowlist operations, never turn a bearer into a session.
use super::{Client, SignedIn, sha256};
use crate::{
    AppState,
    error::{Error, Result},
    random, store,
};
use axum::{
    Json, Router,
    extract::{FromRequestParts, MatchedPath, Path, State},
    http::{StatusCode, header, request::Parts},
    routing::{delete, get},
};
use enzimos_server_protocol::Role;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/keys", get(list).post(create))
        .route("/keys/{id}", delete(revoke))
}

#[derive(Default)]
pub(crate) struct Limits(Mutex<HashMap<String, (i64, u32)>>);
impl Limits {
    pub(crate) fn check(&self, client: String, now: i64, max: u32) -> Result<()> {
        let mut map = self.0.lock().expect("access limits");
        if map.len() >= 4096 {
            map.retain(|_, (end, _)| *end > now);
            if map.len() >= 4096 && !map.contains_key(&client) {
                return Err(Error::too_many(60));
            }
        }
        let slot = map.entry(client).or_default();
        if slot.0 <= now {
            *slot = (now + 60, 0)
        }
        if slot.1 >= max {
            return Err(Error::too_many((slot.0 - now) as u64));
        }
        slot.1 += 1;
        Ok(())
    }
}

fn allowed(method: &str, path: &str, admin: bool) -> bool {
    match method {
        "GET" | "HEAD" => matches!(
            path,
            "/disks"
                | "/notifications"
                | "/settings"
                | "/sensors"
                | "/updates"
                | "/storage"
                | "/storage/smart-pools"
                | "/storage/snapshots"
                | "/storage/disks/{id}/smart"
                | "/storage/smart-settings"
                | "/storage/burn-ins"
                | "/operations/{id}"
        ),
        "POST" => {
            admin
                && matches!(
                    path,
                    "/notifications/read"
                        | "/updates/check"
                        | "/operations"
                        | "/operations/{id}/submit"
                )
        }
        "PUT" => admin && matches!(path, "/settings/time-zone" | "/updates/schedule"),
        _ => false,
    }
}

pub(super) async fn authenticate(parts: &mut Parts, state: &AppState) -> Result<SignedIn> {
    let Client(client) = Client::from_request_parts(parts, state)
        .await
        .expect("infallible");
    let now = state.now();
    state
        .access_limits
        .check(format!("key:{client}"), now, 240)?;
    let value = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let token = value
        .strip_prefix("Bearer ")
        .filter(|t| {
            t.starts_with("ezk_")
                && t.len() == 47
                && parts.headers.get_all(header::AUTHORIZATION).iter().count() == 1
        })
        .unwrap_or("");
    let hash = sha256(token.as_bytes());
    let path = parts
        .extensions
        .get::<MatchedPath>()
        .map(|p| p.as_str())
        .unwrap_or("");
    let path = path.strip_prefix("/api/v1").unwrap_or(path).to_owned();
    let method = parts.method.to_string();
    state
        .store
        .run(move |db| {
            let key = db
                .query_row(
                    "SELECT id,owner,scope,expires,window,uses FROM api_keys WHERE digest=?1",
                    [&hash[..]],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, i64>(5)?,
                        ))
                    },
                )
                .optional()?;
            let Some((id, owner, scope, expires, window, uses)) = key else {
                store::audit(db, now, None, "api-key", &client, "invalid")?;
                return Err(Error::unauthorized());
            };
            let account = store::account_by_id(db, owner)?.ok_or_else(Error::unauthorized)?;
            let log = |outcome: &str| {
                store::audit(
                    db,
                    now,
                    Some(&account.name),
                    &format!("api-key {id} {method} {path}"),
                    &client,
                    outcome,
                )
            };
            if account.disabled || expires <= now {
                log("inactive")?;
                return Err(Error::unauthorized());
            }
            let (end, count) = if window <= now {
                (now + 60, 0)
            } else {
                (window, uses)
            };
            if count >= 120 {
                log("limited")?;
                return Err(Error::too_many((end - now) as u64));
            }
            db.execute(
                "UPDATE api_keys SET window=?1,uses=?2 WHERE id=?3",
                params![end, count + 1, id],
            )?;
            if !allowed(
                &method,
                &path,
                scope == "admin" && account.role == Role::Admin,
            ) || (account.role != Role::Admin
                && !matches!(path.as_str(), "/disks" | "/notifications"))
            {
                log("denied")?;
                return Err(Error::forbidden(
                    "API key scope does not allow this operation",
                ));
            }
            db.execute(
                "UPDATE api_keys SET last_used=?1 WHERE id=?2",
                params![now, id],
            )?;
            log("authorized")?;
            Ok(SignedIn {
                account,
                token_hash: hash,
                csrf_token: String::new(),
                local: false,
            })
        })
        .await
}

async fn list(State(state): State<AppState>, user: SignedIn) -> Result<Json<Vec<Value>>> {
    let id = user.account.id;
    state
        .store
        .run(move |db| {
            let mut stmt = db.prepare(
                "SELECT id,label,scope,expires,last_used FROM api_keys
             WHERE owner=?1 ORDER BY rowid DESC",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "label": r.get::<_, String>(1)?,
                    "scope": r.get::<_, String>(2)?,
                    "expires": r.get::<_, i64>(3)?,
                    "lastUsed": r.get::<_, Option<i64>>(4)?
                }))
            })?;
            Ok(Json(rows.collect::<rusqlite::Result<_>>()?))
        })
        .await
}

#[derive(Deserialize)]
struct Create {
    label: String,
    scope: String,
    days: i64,
}
async fn create(
    State(state): State<AppState>,
    user: SignedIn,
    Client(client): Client,
    Json(req): Json<Create>,
) -> Result<Json<Value>> {
    let now = state.now();
    let label = req.label.trim().to_owned();
    if label.is_empty()
        || label.len() > 64
        || label.chars().any(char::is_control)
        || !(1..=365).contains(&req.days)
        || !matches!(req.scope.as_str(), "read" | "admin")
    {
        return Err(Error::bad_request(
            "request-invalid",
            "Choose a label, scope and lifetime of 1–365 days",
        ));
    }
    if req.scope == "admin" && user.account.role != Role::Admin {
        return Err(Error::forbidden(
            "Administrator scope requires an administrator",
        ));
    }
    let id = data_encoding::HEXLOWER.encode(&random::bytes::<16>());
    let token = format!("ezk_{}", random::token());
    let digest = sha256(token.as_bytes());
    let expires = now + req.days * 86400;
    state
        .store
        .run(move |db| {
            let owner = user.account.id;
            let tx = db.transaction()?;
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM api_keys WHERE owner=?1",
                [owner],
                |r| r.get(0),
            )?;
            if count >= 32 {
                return Err(Error::bad_request(
                    "key-limit",
                    "Revoke an existing key first",
                ));
            }
            let inserted = tx.execute(
                "INSERT INTO api_keys(id,owner,digest,label,scope,expires)
             SELECT ?1,id,?2,?3,?4,?5 FROM accounts
             WHERE id=?6 AND uid128=?7 AND disabled=0 AND (?4='read' OR role='admin')",
                params![
                    id,
                    &digest[..],
                    label,
                    req.scope,
                    expires,
                    owner,
                    user.account.uid128
                ],
            )?;
            if inserted != 1 {
                return Err(Error::unauthorized());
            }
            store::audit(
                &tx,
                now,
                Some(&user.account.name),
                &format!("api-key-create {id} {}", req.scope),
                &client,
                "ok",
            )?;
            tx.commit()?;
            Ok(Json(json!({"id":id,"token":token,"expires":expires})))
        })
        .await
}

async fn revoke(
    State(state): State<AppState>,
    user: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let now = state.now();
    state
        .store
        .run(move |db| {
            let tx = db.transaction()?;
            if tx.execute(
                "DELETE FROM api_keys WHERE id=?1 AND owner=?2",
                params![id, user.account.id],
            )? != 1
            {
                return Err(Error::new(
                    StatusCode::NOT_FOUND,
                    "not-found",
                    "Unknown key",
                ));
            }
            store::audit(
                &tx,
                now,
                Some(&user.account.name),
                &format!("api-key-revoke {id}"),
                &client,
                "ok",
            )?;
            tx.commit()?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await?;
    let _ = state.updates.send(crate::dashboard::Update::SessionEnded);
    Ok(StatusCode::NO_CONTENT)
}
