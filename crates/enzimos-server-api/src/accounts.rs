//! Account management for administrators, and keeping each account's share
//! login in step with its password.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{Account, AccountCreate, AccountPassword, NotificationLevel};

use crate::auth::{Admin, Client, account_view, audit, password, valid_name};
use crate::error::{Error, Result};
use crate::system::Call;
use crate::{AppState, dashboard, store};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(list).post(create))
        .route("/accounts/{name}", axum::routing::delete(remove))
        .route("/accounts/{name}/password", post(set_password))
}

/// Sets the account's share login to `password`. Shares are secondary to the
/// account itself, so a failure is reported as a notification, not an error.
pub async fn sync_share_login(state: &AppState, name: &str, password: &str) {
    let call = Call::SetShareUser {
        name: name.to_owned(),
        password: password.to_owned(),
    };
    if let Err(e) = state.system.call(call).await {
        tracing::warn!(
            name,
            code = e.code,
            message = e.message,
            "share login not updated"
        );
        let _ = dashboard::notify(
            state,
            NotificationLevel::Warning,
            "Share sign-in not updated".into(),
            format!(
                "{name} cannot sign in to shares with the new password yet: {}",
                e.message
            ),
        )
        .await;
    }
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
    let hash = state.hasher.hash(req.password.clone()).await?;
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
                "an account with this name exists",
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
    sync_share_login(&state, &req.name, &req.password).await;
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
    let hash = state.hasher.hash(req.password.clone()).await?;
    let target = name.clone();
    let changed = state
        .store
        .run(move |conn| {
            let Some(row) = store::account_by_name(conn, &target)? else {
                return Ok(false);
            };
            store::set_password(conn, row.id, &hash)?;
            // Every session of that account ends.
            store::delete_other_sessions(conn, row.id, &[0; 32])?;
            Ok(true)
        })
        .await?;
    if !changed {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such account",
        ));
    }
    audit(
        &state,
        Some(signed_in.account.name),
        "account-password-set",
        client,
        "ok",
    )
    .await;
    sync_share_login(&state, &name, &req.password).await;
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
    let target = name.clone();
    let removed = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            let Some(row) = store::account_by_name(&tx, &target)? else {
                return Ok(false);
            };
            store::delete_account(&tx, row.id)?;
            if store::admin_count(&tx)? == 0 {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "last-admin",
                    "the server needs an administrator",
                ));
            }
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if !removed {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such account",
        ));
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
