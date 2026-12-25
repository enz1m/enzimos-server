//! Account management for administrators, and share passwords.
//!
//! An account's share password is separate from its sign-in password: SMB
//! keeps passwords as unsalted NT hashes, which must never exist for the
//! password that guards the dashboard, 2FA and the API. An account without a
//! share password has no SMB access.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Account, AccountCreate, AccountPassword, Role, SharePasswordReply, SharePasswordRequest,
};

use crate::auth::{Admin, Client, SignedIn, account_view, audit, check_new_name, password};
use crate::error::{Error, Result};
use crate::system::Call;
use crate::{AppState, random, store};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(list).post(create))
        .route("/accounts/{name}", axum::routing::delete(remove))
        .route("/accounts/{name}/password", post(set_password))
        .route("/accounts/{name}/access", get(lasting_access))
        .route("/accounts/{name}/role", post(change_role))
        .route("/accounts/{name}/sessions", get(active_sessions))
        .route(
            "/accounts/{name}/sessions/{id}",
            axum::routing::delete(revoke_session),
        )
        .route(
            "/accounts/{name}/share-password",
            post(set_share_password).delete(clear_share_password),
        )
}

/// Makes sure the account has a share login, without SMB access until a
/// share password is set. Shares are secondary to the account, so a failure
/// is logged; the next share-password change retries it.
pub async fn ensure_share_login(state: &AppState, name: &str) {
    let call = Call::SetShareUser {
        name: name.to_owned(),
        password: String::new(),
    };
    if let Err(e) = state.system.call(call).await {
        tracing::warn!(
            name,
            code = e.code,
            message = e.message,
            "share login not created"
        );
    }
}

/// Held while the login of a deleted account goes, so that a new account of
/// the same name cannot lose its own. The root service finishes a removal
/// even when nobody waits for it, so it runs in a task of its own.
static LOGIN_REMOVAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Removes the share logins of deleted accounts. One that stays would keep
/// its access, so a failed removal is repeated until it succeeds.
pub async fn finish_login_removals(state: &AppState) {
    let state = state.clone();
    let _ = tokio::spawn(async move { remove_logins(&state).await }).await;
}

async fn remove_logins(state: &AppState) {
    let _held = LOGIN_REMOVAL.lock().await;
    let Ok(names) = state.store.run(|conn| store::login_removals(conn)).await else {
        return;
    };
    for name in names {
        let lookup = name.clone();
        let taken = state
            .store
            .run(move |conn| Ok(store::account_by_name(conn, &lookup)?.is_some()))
            .await;
        let done = match taken {
            Ok(true) => Ok(()),
            Ok(false) => state
                .system
                .call(Call::RemoveShareUser { name: name.clone() })
                .await
                .map(drop),
            Err(_) => return,
        };
        // Refused as invalid: the name belongs to no share login.
        if let Err(e) = done
            && e.code != "request-invalid"
        {
            tracing::warn!(
                name,
                code = e.code,
                message = e.message,
                "share login not removed yet"
            );
            continue;
        }
        let _ = state
            .store
            .run(move |conn| store::set_login_removal(conn, &name, false))
            .await;
    }
}

/// Clears share logins made from sign-in passwords before share passwords
/// existed. Runs at start-up until every account is done.
pub async fn clear_legacy_share_logins(state: &AppState) {
    let pending = state
        .store
        .run(|conn| store::setting(conn, store::CLEAR_SHARE_LOGINS))
        .await;
    if !matches!(pending, Ok(Some(_))) {
        return;
    }
    let Ok(accounts) = state.store.run(|conn| store::accounts(conn)).await else {
        return;
    };
    for account in accounts {
        let call = Call::SetShareUser {
            name: account.name.clone(),
            password: String::new(),
        };
        if let Err(e) = state.system.call(call).await {
            tracing::warn!(
                name = account.name,
                code = e.code,
                "old share login not cleared yet"
            );
            return;
        }
    }
    let _ = state
        .store
        .run(|conn| store::set_setting(conn, store::CLEAR_SHARE_LOGINS, None))
        .await;
    tracing::info!("old share logins cleared");
}

/// A generated share password: 24 letters and digits without look-alikes,
/// in groups of four, about 120 bits.
pub fn generate_share_password() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let bytes = random::bytes::<24>();
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
        .collect();
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// Sets or clears an account's share password in Samba and in the database,
/// where it is kept sealed so paired devices can receive it, and tells the
/// account's devices.
pub async fn apply_share_password(
    state: &AppState,
    id: i64,
    name: &str,
    password: Option<String>,
) -> Result<()> {
    state
        .system
        .call(Call::SetShareUser {
            name: name.to_owned(),
            password: password.clone().unwrap_or_default(),
        })
        .await?;
    let now = state.now();
    let sealed = password.map(|p| state.sealer.seal(p.as_bytes()));
    state
        .store
        .run(move |conn| {
            store::set_share_password_at(
                conn,
                id,
                sealed.is_some().then_some(now),
                sealed.as_deref(),
            )
        })
        .await?;
    let _ = state
        .updates
        .send(crate::dashboard::Update::Credentials(name.to_owned()));
    Ok(())
}

/// Gives the account a share password its devices can receive, unless it
/// already has one the server can hand out.
pub async fn ensure_device_share_password(state: &AppState, id: i64) -> Result<()> {
    let row = state
        .store
        .run(move |conn| store::account_by_id(conn, id))
        .await?
        .ok_or_else(Error::unauthorized)?;
    let usable = row
        .share_password_sealed
        .as_deref()
        .and_then(|sealed| state.sealer.open_sealed(sealed))
        .is_some();
    if usable {
        return Ok(());
    }
    apply_share_password(state, id, &row.name, Some(generate_share_password())).await
}

/// After a device that could open shares is removed: a new share password,
/// which the account's other devices receive.
pub async fn rotate_share_password(state: &AppState, id: i64) -> Result<()> {
    let row = state
        .store
        .run(move |conn| store::account_by_id(conn, id))
        .await?;
    match row {
        Some(row) if row.share_password_at.is_some() => {
            apply_share_password(state, id, &row.name, Some(generate_share_password())).await
        }
        _ => Ok(()),
    }
}

/// Administrators manage every account's share password; others only their own.
fn may_manage(signed_in: &SignedIn, name: &str) -> Result<()> {
    if signed_in.account.role == Role::Admin || signed_in.account.name == name {
        Ok(())
    } else {
        Err(Error::forbidden(
            "you can change only your own share password",
        ))
    }
}

async fn account_id(state: &AppState, name: &str) -> Result<i64> {
    Ok(account_ids(state, name).await?.0)
}

/// Its number in the database, and the ID others know it by.
async fn account_ids(state: &AppState, name: &str) -> Result<(i64, String)> {
    let target = name.to_owned();
    state
        .store
        .run(move |conn| store::account_by_name(conn, &target))
        .await?
        .map(|row| (row.id, row.uid128))
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not-found", "no such account"))
}

async fn set_share_password(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<SharePasswordRequest>,
) -> Result<Json<SharePasswordReply>> {
    may_manage(&signed_in, &name)?;
    let id = account_id(&state, &name).await?;
    let (password, generated) = match req.password {
        Some(password) => {
            password::check_new(&password)?;
            (password, false)
        }
        None => (generate_share_password(), true),
    };
    apply_share_password(&state, id, &name, Some(password.clone())).await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "share-password-set",
        client,
        "ok",
    )
    .await;
    Ok(Json(SharePasswordReply {
        generated: generated.then_some(password),
    }))
}

async fn clear_share_password(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(name): Path<String>,
) -> Result<StatusCode> {
    may_manage(&signed_in, &name)?;
    let id = account_id(&state, &name).await?;
    apply_share_password(&state, id, &name, None).await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "share-password-clear",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list(State(state): State<AppState>, _admin: Admin) -> Result<Json<Vec<Account>>> {
    let rows = state.store.run(|conn| store::accounts(conn)).await?;
    Ok(Json(rows.iter().map(account_view).collect()))
}

async fn create(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<AccountCreate>,
) -> Result<(StatusCode, Json<Account>)> {
    check_new_name(&req.name)?;
    password::check_new(&req.password)?;
    let hash = state.hasher.hash(req.password).await?;
    // All of it is done even when the caller leaves in the meantime.
    let row = tokio::spawn(async move {
        let row = insert(&state, req.name.clone(), req.role, hash).await?;
        audit(
            &state,
            Some(signed_in.account.name),
            "account-create",
            client,
            "ok",
        )
        .await;
        ensure_share_login(&state, &req.name).await;
        Ok::<_, Error>(row)
    })
    .await
    .map_err(Error::internal)??;
    Ok((StatusCode::CREATED, Json(account_view(&row))))
}

async fn insert(
    state: &AppState,
    name: String,
    role: Role,
    hash: String,
) -> Result<store::AccountRow> {
    let _held = LOGIN_REMOVAL.lock().await;
    let lookup = name.clone();
    let taken = state
        .store
        .run(move |conn| Ok(store::account_by_name(conn, &lookup)?.is_some()))
        .await?;
    // A login left by a deleted account would bring its access along.
    if !taken {
        state
            .system
            .call(Call::RemoveShareUser { name: name.clone() })
            .await
            .map_err(|e| {
                tracing::warn!(
                    name,
                    code = e.code,
                    message = e.message,
                    "old share login not removed"
                );
                Error::new(StatusCode::CONFLICT, "old-login", e.message)
            })?;
    }
    let now = state.now();
    state
        .store
        .run(move |conn| {
            if store::account_by_name(conn, &name)?.is_some() {
                return Ok(None);
            }
            let id = store::insert_account(conn, &name, role, &hash, now)?;
            store::set_login_removal(conn, &name, false)?;
            store::account_by_id(conn, id)
        })
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "name-taken",
                "An account with this name already exists.",
            )
        })
}

/// What keeps working after a password reset: paired devices, API keys and SSH
/// keys in sandboxes.
async fn lasting_access(
    State(state): State<AppState>,
    _admin: Admin,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>> {
    let (id, uid) = account_ids(&state, &name).await?;
    let devices: Vec<String> = crate::devices::account_devices(&state, id)
        .await?
        .into_iter()
        .map(|d| d.name)
        .collect();
    let now = state.now();
    let keys = state
        .store
        .run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT label FROM api_keys WHERE owner = ?1 AND expires > ?2 ORDER BY rowid DESC",
            )?;
            let rows = stmt.query_map([id, now], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    // `null` when they can't be listed; the rest still counts.
    let sandbox_keys = crate::sandboxes::account_keys(&uid)
        .await
        .inspect_err(|e| tracing::warn!(code = e.code, message = e.message, "SSH keys not listed"))
        .ok();
    Ok(Json(
        serde_json::json!({ "devices": devices, "keys": keys, "sandboxKeys": sandbox_keys }),
    ))
}

async fn set_password(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<AccountPassword>,
) -> Result<StatusCode> {
    password::check_new(&req.password)?;
    let hash = state.hasher.hash(req.password).await?;
    let target = name.clone();
    let end_access = req.end_access;
    let reset = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            let Some(row) = store::account_by_name(&tx, &target)? else {
                return Ok(None);
            };
            store::set_password(&tx, row.id, &hash)?;
            crate::agents::end_access(&tx, row.id)?;
            // Every session of that account ends.
            let deleted = store::delete_other_sessions(&tx, row.id, &[0; 32])?;
            if end_access {
                tx.execute("DELETE FROM api_keys WHERE owner = ?1", [row.id])?;
            }
            tx.commit()?;
            Ok(Some((row.id, row.uid128, deleted)))
        })
        .await?;
    let Some((id, uid, deleted)) = reset else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such account",
        ));
    };
    crate::auth::end_sessions(&state, &deleted).await;
    let actor = signed_in.account.name;
    audit(
        &state,
        Some(actor.clone()),
        "account-password-set",
        client.clone(),
        "ok",
    )
    .await;
    if end_access {
        let keys = crate::sandboxes::forget_account(&uid).await;
        let devices = crate::devices::forget_account_devices(&state, id, &actor, &client).await;
        audit(
            &state,
            Some(actor),
            "account-access-end",
            client,
            if devices.is_ok() && keys.is_ok() {
                "ok"
            } else {
                "failed"
            },
        )
        .await;
        devices.map_err(|e| {
            tracing::warn!(code = e.code, message = e.message, "device not removed");
            Error::new(
                StatusCode::CONFLICT,
                "devices-not-removed",
                "The password was changed and the API keys were removed, but not every device could be. Remove the remaining devices on the Devices page.",
            )
        })?;
        keys.map_err(|e| {
            tracing::warn!(code = e.code, message = e.message, "SSH keys not removed");
            Error::new(
                StatusCode::CONFLICT,
                "sandbox-keys-not-removed",
                "The password was changed, but the SSH keys in sandboxes could not be removed. Remove them on the Developer page.",
            )
        })?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
) -> Result<StatusCode> {
    if name == signed_in.account.name {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "self",
            "you cannot remove your own account",
        ));
    }
    // Fence every paired identity in the privileged writer first. A
    // concurrent join with an already authenticated certificate cannot
    // restore a peer after this point.
    let _access = crate::settings::SSH_ACCESS.lock().await;
    let lookup = name.clone();
    let (owner, uid, devices) = state
        .store
        .run(move |conn| {
            let row = store::account_by_name(conn, &lookup)?
                .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not-found", "no such account"))?;
            let ids = store::devices(conn, Some(row.id))?
                .into_iter()
                .map(|d| d.id)
                .collect::<Vec<_>>();
            Ok((row.id, row.uid128, ids))
        })
        .await?;
    for id in &devices {
        crate::replication::fence(&state, id).await?;
        state
            .system
            .call(Call::VpnForgetDevice { device: id.clone() })
            .await?;
    }
    state
        .system
        .call(Call::RevokeSmartAccount { uid: uid.clone() })
        .await?;
    let account = uid.clone();
    let fenced = devices.clone();
    let target = name.clone();
    let removed = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            let Some(row) = store::account_by_name(&tx, &target)? else {
                return Ok(None);
            };
            if row.uid128 != uid {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "account-changed",
                    "the account changed",
                ));
            }
            if row.id != owner
                || store::devices(&tx, Some(owner))?
                    .iter()
                    .any(|d| !fenced.contains(&d.id))
            {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "devices-changed",
                    "Paired devices changed. Review the account again.",
                ));
            }
            let deleted_sessions = store::session_hashes_for_account(&tx, row.id)?;
            store::delete_account(&tx, row.id)?;
            store::set_login_removal(&tx, &row.name, true)?;
            if store::admin_count(&tx)? == 0 {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "last-admin",
                    "the server needs an administrator",
                ));
            }
            tx.commit()?;
            Ok(Some(deleted_sessions))
        })
        .await?;
    let Some(deleted_sessions) = removed else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such account",
        ));
    };
    crate::auth::end_sessions(&state, &deleted_sessions).await;
    forget_sandbox_keys(&account).await;
    for id in devices {
        let _ = state
            .updates
            .send(crate::dashboard::Update::DeviceRemoved(id));
    }
    audit(
        &state,
        Some(signed_in.account.name),
        "account-remove",
        client,
        "ok",
    )
    .await;
    finish_login_removals(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct ChangeRole {
    uid128: String,
    role: Role,
}

fn account_missing() -> Error {
    Error::new(
        StatusCode::NOT_FOUND,
        "not-found",
        "no such account or session",
    )
}

/// For an account that is no longer an administrator's. What fails here is
/// tried again by `agents::sandboxes::follow`.
async fn forget_sandbox_keys(account: &str) {
    if let Err(e) = crate::sandboxes::forget_account(account).await {
        tracing::warn!(code = e.code, message = e.message, "SSH keys not removed");
    }
}

async fn change_role(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(change): Json<ChangeRole>,
) -> Result<StatusCode> {
    let actor_uid = actor.account.uid128;
    let demoted = (change.role == Role::Member).then(|| change.uid128.clone());
    let deleted = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            // A concurrent demotion may have ended this administrator's session.
            let current =
                store::session(&tx, &actor.token_hash)?.ok_or_else(Error::unauthorized)?;
            if current.account.uid128 != actor_uid
                || current.account.role != Role::Admin
                || current.federated
                || current.account.disabled
            {
                return Err(Error::forbidden("local administrator required"));
            }
            let target = store::account_by_name(&tx, &name)?
                .filter(|a| a.uid128 == change.uid128)
                .ok_or_else(account_missing)?;
            if target.uid128 == actor_uid {
                return Err(Error::forbidden(
                    "another administrator must change your role",
                ));
            }
            if target.role == change.role {
                return Ok(Vec::new());
            }
            let role = match change.role {
                Role::Admin => "admin",
                Role::Member => "member",
            };
            tx.execute(
                "UPDATE accounts SET role=?1 WHERE id=?2",
                rusqlite::params![role, target.id],
            )?;
            if store::admin_count(&tx)? == 0 {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "last-admin",
                    "the server needs an administrator",
                ));
            }
            if change.role == Role::Member {
                // They would work again if the account were promoted later.
                crate::agents::end_access(&tx, target.id)?;
                tx.execute(
                    "DELETE FROM api_keys WHERE owner = ?1 AND scope = 'admin'",
                    [target.id],
                )?;
            }
            let deleted = store::delete_other_sessions(&tx, target.id, &[0; 32])?;
            tx.commit()?;
            Ok(deleted)
        })
        .await?;
    crate::auth::end_sessions(&state, &deleted).await;
    if let Some(account) = demoted {
        forget_sandbox_keys(&account).await;
    }
    audit(
        &state,
        Some(actor.account.name),
        "account-role-change",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// Never send the cookie hash used internally by the encryption service.
fn public_session_id(hash: &[u8; 32]) -> String {
    use sha2::{Digest, Sha256};
    data_encoding::HEXLOWER.encode(&Sha256::digest(hash))
}

async fn active_sessions(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(name): Path<String>,
) -> Result<Json<Vec<serde_json::Value>>> {
    let now = state.now();
    state.store.run(move |conn| {
        let target = store::account_by_name(conn,&name)?.ok_or_else(account_missing)?;
        let mut stmt = conn.prepare("SELECT token_hash, client, created_at, last_seen FROM sessions
            WHERE account_id=?1 AND last_seen>=?2 AND created_at>=?3 ORDER BY last_seen DESC")?;
        let rows = stmt.query_map(rusqlite::params![target.id,now-crate::auth::IDLE_SECONDS,now-crate::auth::ABSOLUTE_SECONDS],|row| {
            let hash: [u8;32] = row.get(0)?;
            Ok(serde_json::json!({"id":public_session_id(&hash),"current":hash==actor.token_hash,
                "client":row.get::<_,String>(1)?,"createdAt":row.get::<_,i64>(2)?,"lastSeen":row.get::<_,i64>(3)?}))
        })?;
        Ok(Json(rows.collect::<rusqlite::Result<Vec<_>>>()?))
    }).await
}

async fn revoke_session(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Client(client): Client,
    Path((name, id)): Path<(String, String)>,
) -> Result<StatusCode> {
    let deleted = state
        .store
        .run(move |conn| {
            let target = store::account_by_name(conn, &name)?.ok_or_else(account_missing)?;
            let hash = store::session_hashes_for_account(conn, target.id)?
                .into_iter()
                .find(|hash| public_session_id(hash) == id)
                .ok_or_else(account_missing)?;
            if hash == actor.token_hash {
                return Err(Error::forbidden("use sign out for the current session"));
            }
            store::delete_session(conn, &hash)?;
            Ok(hash)
        })
        .await?;
    crate::auth::end_sessions(&state, &[deleted]).await;
    audit(
        &state,
        Some(actor.account.name),
        "account-session-revoke",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
