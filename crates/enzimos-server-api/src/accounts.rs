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

use crate::auth::{Admin, Client, SignedIn, account_view, audit, password, valid_name};
use crate::error::{Error, Result};
use crate::system::Call;
use crate::{AppState, random, store};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(list).post(create))
        .route("/accounts/{name}", axum::routing::delete(remove))
        .route("/accounts/{name}/password", post(set_password))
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
    let target = name.to_owned();
    state
        .store
        .run(move |conn| store::account_by_name(conn, &target))
        .await?
        .map(|row| row.id)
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
    if !valid_name(&req.name) {
        return Err(Error::bad_request(
            "invalid-name",
            "use lowercase letters, digits, - and _",
        ));
    }
    password::check_new(&req.password)?;
    let hash = state.hasher.hash(req.password).await?;
    let (name, role, now) = (req.name.clone(), req.role, state.now());
    let row = state
        .store
        .run(move |conn| {
            if store::account_by_name(conn, &name)?.is_some() {
                return Ok(None);
            }
            let id = store::insert_account(conn, &name, role, &hash, now)?;
            store::account_by_id(conn, id)
        })
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "name-taken",
                "An account with this name already exists.",
            )
        })?;
    audit(
        &state,
        Some(signed_in.account.name),
        "account-create",
        client,
        "ok",
    )
    .await;
    ensure_share_login(&state, &req.name).await;
    Ok((StatusCode::CREATED, Json(account_view(&row))))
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
    let deleted = state
        .store
        .run(move |conn| {
            let Some(row) = store::account_by_name(conn, &target)? else {
                return Ok(None);
            };
            store::set_password(conn, row.id, &hash)?;
            // Every session of that account ends.
            let deleted = store::delete_other_sessions(conn, row.id, &[0; 32])?;
            Ok(Some(deleted))
        })
        .await?;
    let Some(deleted) = deleted else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such account",
        ));
    };
    crate::auth::purge_encryption_sessions(&state, &deleted).await;
    audit(
        &state,
        Some(signed_in.account.name),
        "account-password-set",
        client,
        "ok",
    )
    .await;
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
    crate::auth::purge_encryption_sessions(&state, &deleted_sessions).await;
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
    if let Err(e) = state
        .system
        .call(Call::RemoveShareUser { name: name.clone() })
        .await
    {
        tracing::warn!(
            name,
            code = e.code,
            message = e.message,
            "share login not removed"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}
