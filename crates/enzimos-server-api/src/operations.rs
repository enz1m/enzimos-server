//! Planning and submitting changes for whoever asks. Every front end goes
//! through here, so each change gets the same checks and the same record.

use enzimos_server_protocol::{Operation, OperationRequest, OperationSubmit};
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{SignedIn, confirm_password};
use crate::error::{Error, Result};
use crate::random;
use crate::storage::{Confirm, OPERATIONS};
use crate::system::Call;

#[derive(Clone)]
pub(crate) struct Caller {
    pub signed_in: SignedIn,
    pub client: String,
    /// Who asked for it on the account's behalf.
    pub agent: Option<&'static str>,
}

pub(crate) fn new_id() -> String {
    data_encoding::HEXLOWER.encode(&random::bytes::<16>())
}

fn valid_id(id: &str) -> Result<()> {
    if id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(Error::bad_request("request-invalid", "not an operation id"))
    }
}

pub(crate) fn operation(record: Value) -> Result<Operation> {
    let mut operation: Operation = serde_json::from_value(record).map_err(Error::internal)?;
    operation.needs_password = OPERATIONS
        .iter()
        .find(|(name, _)| *name == operation.operation)
        .is_some_and(|(_, confirm)| match confirm {
            Confirm::Session => false,
            Confirm::Password => true,
            Confirm::PasswordIf(needed) => needed(&operation.plan),
        });
    Ok(operation)
}

async fn check_share_accounts(store: &crate::store::Store, expected: &Value) -> Result<()> {
    if expected.is_null() {
        return Ok(());
    }
    let ids: std::collections::BTreeMap<String, String> = serde_json::from_value(expected.clone())
        .map_err(|_| Error::bad_request("request-invalid", "Expected account IDs by login name"))?;
    store
        .run(move |conn| {
            for (name, uid) in ids {
                if !crate::store::account_by_name(conn, &name)?.is_some_and(|row| row.uid128 == uid)
                {
                    return Err(Error::bad_request(
                        "account-changed",
                        "This account changed. Reload and select it again.",
                    ));
                }
            }
            Ok(())
        })
        .await
}

#[tokio::test]
async fn sharing_rejects_a_reused_login_name() {
    use crate::store::{Store, account_by_id, delete_account, insert_account};
    use enzimos_server_protocol::Role;
    let store = Store::in_memory().unwrap();
    let (id, uid) = store
        .run(|conn| {
            let id = insert_account(conn, "reader", Role::Member, "", 1)?;
            Ok((id, account_by_id(conn, id)?.unwrap().uid128))
        })
        .await
        .unwrap();
    let expected = json!({"reader": uid});
    check_share_accounts(&store, &expected).await.unwrap();
    store
        .run(move |conn| {
            delete_account(conn, id)?;
            insert_account(conn, "reader", Role::Member, "", 2)?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        check_share_accounts(&store, &expected)
            .await
            .unwrap_err()
            .code,
        "account-changed"
    );
}

fn activity_detail(action: &str, data: &Value) -> Value {
    // Plans can contain credentials. Only copy display names and known control verbs.
    let fields: &[&str] = match action.split('-').next() {
        Some("app") => &["name", "id"],
        Some("vm") => &["name", "vm"],
        Some("disk" | "disks") => &["disk", "name"],
        Some("pool" | "share" | "dataset" | "snapshot" | "smart" | "array") => {
            &["name", "dataset", "folder", "pool", "disk"]
        }
        _ => &[],
    };
    let target = [data, &data["params"], &data["config"]]
        .into_iter()
        .find_map(|obj| {
            fields.iter().find_map(|key| {
                obj[*key]
                    .as_str()
                    .filter(|v| !v.is_empty() && v.len() <= 255 && !v.contains(char::is_control))
            })
        });
    let verb = data["action"].as_str().filter(|v| {
        matches!(
            *v,
            "start"
                | "stop"
                | "restart"
                | "shutdown"
                | "reboot"
                | "pause"
                | "resume"
                | "force-off"
                | "reset"
        )
    });
    json!({"target":target, "verb":verb})
}

// Only activity rows may lag behind a power cut. Keep the primary
// connection at FULL even on error, and serialize with its other writes.
fn activity_writer(db: &rusqlite::Connection) -> Option<rusqlite::Connection> {
    let path = db.path().filter(|path| !path.is_empty())?;
    let writer =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .ok()?;
    let mode: String = writer
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .ok()?;
    if mode != "wal" {
        return None;
    }
    writer
        .execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL")
        .ok()?;
    Some(writer)
}

async fn record_change(
    state: &AppState,
    actor: String,
    agent: Option<&'static str>,
    action: &'static str,
    client: String,
    outcome: &'static str,
    detail: Value,
) {
    let now = state.now();
    let result = state
        .store
        .run(move |conn| {
            let activity = match (action, outcome) {
                (
                    "smart-folder-share"
                    | "smart-folder-create"
                    | "smart-folder-delete"
                    | "smart-pool-create",
                    "planned" | "submitted",
                ) => activity_writer(conn),
                _ => None,
            };
            activity.as_ref().unwrap_or(conn).execute(
                "INSERT INTO audit (at,actor,agent,action,client,outcome,detail)
                 VALUES (?,?,?,?,?,?,?)",
                rusqlite::params![
                    now,
                    actor,
                    agent,
                    action,
                    client,
                    outcome,
                    detail.to_string()
                ],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = result {
        tracing::error!(?e, "audit write failed");
    }
}

pub(crate) async fn plan(
    state: &AppState,
    caller: Caller,
    mut req: OperationRequest,
) -> Result<Operation> {
    let Some((name, _)) = OPERATIONS.iter().find(|(name, _)| *name == req.operation) else {
        return Err(Error::bad_request("unknown-operation", "no such operation"));
    };
    let account = caller.signed_in.account.name.clone();
    if !req.params.is_object() {
        return Err(Error::bad_request("request-invalid", "params is an object"));
    }
    if req.operation == "smart-pool-import" {
        crate::smart_restore::prepare(state, &mut req.params).await?;
    }
    if req.operation == "share-set" {
        check_share_accounts(&state.store, &req.params["expectedAccounts"]).await?;
    }
    let held_key = match req.operation.as_str() {
        "smart-pool-create" | "pool-create" => req.params["encrypted"].as_bool() == Some(true),
        "disk-replace" | "array-parity" | "import-adopt" | "cache-adopt" | "pool-import"
        | "import-readonly" => req.params["prepId"].is_string(),
        _ => false,
    };
    if held_key {
        let session_id = data_encoding::HEXLOWER.encode(&caller.signed_in.token_hash);
        req.params["prepActor"] = json!(account);
        req.params["prepSession"] = json!(session_id);
    }
    if matches!(
        req.operation.as_str(),
        "smart-folder-share" | "smart-pool-reassign-owners"
    ) {
        let users: Vec<String> = serde_json::from_value(req.params["users"].clone())
            .map_err(|_| Error::bad_request("request-invalid", "users must be account names"))?;
        let verified = state
            .store
            .run(move |conn| {
                let mut mapped = std::collections::BTreeMap::new();
                for name in users {
                    let row = crate::store::account_by_name(conn, &name)?
                        .filter(|r| !r.disabled && r.share_password_at.is_some())
                        .ok_or_else(|| {
                            Error::bad_request(
                                "request-invalid",
                                "an enabled share login is required",
                            )
                        })?;
                    mapped.insert(row.uid128, row.name);
                }
                Ok(mapped)
            })
            .await?;
        req.params["principals"] = json!(verified);
    }
    if req.operation == "smart-folder-delete"
        && let Some(cloud) = &state.cloud
        && let Some(folder) = req.params["folder"].as_str()
    {
        let copies = cloud
            .copies_of(&state.sealer, &format!("smart:{folder}"))
            .await?;
        if !copies.is_empty() {
            return Err(Error::bad_request(
                "smart-folder-backed-up",
                format!(
                    "This folder is part of an off-site copy: {}. Take it out there first, then delete it.",
                    copies.join(", ")
                ),
            ));
        }
    }
    let mut detail = activity_detail(name, &req.params);
    let record = state
        .system
        .call(Call::Plan {
            id: new_id(),
            operation: req.operation,
            params: req.params,
            actor: account.clone(),
        })
        .await;
    let outcome = if record.is_ok() { "planned" } else { "refused" };
    if let Err(error) = &record {
        detail["reason"] = json!(error.code);
    }
    record_change(
        state,
        account,
        caller.agent,
        name,
        caller.client,
        outcome,
        detail,
    )
    .await;
    operation(record?)
}

pub(crate) async fn submit(
    state: &AppState,
    caller: Caller,
    id: String,
    req: OperationSubmit,
) -> Result<Operation> {
    let planned = status(state, id.clone()).await?;
    if let Some(warning) = planned.plan["vmPoolWarning"].as_str()
        && req.vm_pool_warning.as_deref() != Some(warning)
    {
        return Err(Error::bad_request("vm-pool-confirmation", warning));
    }
    if planned.needs_password {
        if !caller.signed_in.local {
            return Err(Error::password_unavailable());
        }
        let password = req.password.unwrap_or_default();
        confirm_password(state, &caller.signed_in, &caller.client, password).await?;
    }
    let importing = planned.operation == "smart-pool-import"
        && planned.state == enzimos_server_protocol::OperationState::Planned;
    let login_guard = if importing {
        let guard = crate::accounts::LOGIN_REMOVAL.lock().await;
        let mut params = planned.plan["params"].clone();
        crate::smart_restore::prepare(state, &mut params).await?;
        if params != planned.plan["params"] {
            return Err(Error::bad_request("share-changed", "Review access again."));
        }
        Some(guard)
    } else if planned.operation == "share-set" {
        let guard = crate::accounts::LOGIN_REMOVAL.lock().await;
        check_share_accounts(&state.store, &planned.plan["expectedAccounts"]).await?;
        Some(guard)
    } else {
        None
    };
    let record = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: req.plan_sha256,
        })
        .await;
    drop(login_guard);
    if let Ok(ref raw) = record
        && let Ok(op) = operation(raw.clone())
        && op.operation == "app-install"
    {
        crate::storage::spawn_app_install_watcher(state.clone(), id);
    }
    let action = OPERATIONS
        .iter()
        .find(|(name, _)| *name == planned.operation)
        .map_or("operation-submit", |(name, _)| name);
    let outcome = if record.is_ok() {
        "submitted"
    } else {
        "refused"
    };
    let mut detail = activity_detail(action, &planned.plan);
    if let Err(error) = &record {
        detail["reason"] = json!(error.code);
    } else {
        detail["operation"] = json!(planned.id);
    }
    record_change(
        state,
        caller.signed_in.account.name,
        caller.agent,
        action,
        caller.client,
        outcome,
        detail,
    )
    .await;
    operation(record?)
}

pub(crate) async fn status(state: &AppState, id: String) -> Result<Operation> {
    read_status(state, id, false).await
}

pub(crate) async fn read_status(state: &AppState, id: String, wait: bool) -> Result<Operation> {
    valid_id(&id)?;
    let op = operation(if wait {
        state.system.wait_status(id).await?
    } else {
        state.system.call(Call::Status { id }).await?
    })?;
    if op.operation == "smart-pool-import"
        && op.state == enzimos_server_protocol::OperationState::Completed
        && let Some(pool) = op.plan["params"]["revision"]["pool"].as_str()
    {
        crate::smart_restore::consume(&state.store, pool.to_owned()).await?;
    }
    Ok(op)
}

/// Plans and submits in one step, for changes that need no separate review.
/// Returns the operation's id and record; the caller records the outcome.
pub(crate) async fn run(
    state: &AppState,
    actor: &str,
    operation: &str,
    params: Value,
) -> Result<(String, Value)> {
    let id = new_id();
    let plan = state
        .system
        .call(Call::Plan {
            id: id.clone(),
            operation: operation.into(),
            params,
            actor: actor.into(),
        })
        .await?;
    if let Some(warning) = plan["plan"]["vmPoolWarning"].as_str() {
        return Err(Error::bad_request("vm-pool-confirmation", warning));
    }
    let record = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: plan["planSha256"].as_str().unwrap_or_default().to_owned(),
        })
        .await?;
    Ok((id, record))
}
