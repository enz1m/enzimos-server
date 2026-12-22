//! Planning and submitting changes for whoever asks. Every front end goes
//! through here, so each change gets the same checks and the same record.

use enzimos_server_protocol::{Operation, OperationRequest, OperationSubmit};
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{SignedIn, audit};
use crate::error::{Error, Result};
use crate::random;
use crate::storage::OPERATIONS;
use crate::system::Call;

/// Who asks for a change, and from where.
pub(crate) struct Caller {
    pub account: String,
    pub session: [u8; 32],
    pub client: String,
}

impl Caller {
    pub fn new(signed_in: SignedIn, client: String) -> Self {
        Self {
            account: signed_in.account.name,
            session: signed_in.token_hash,
            client,
        }
    }
}

fn new_id() -> String {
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
    serde_json::from_value(record).map_err(Error::internal)
}

/// Plans a change for review.
pub(crate) async fn plan(
    state: &AppState,
    caller: Caller,
    mut req: OperationRequest,
) -> Result<Operation> {
    let Some(name) = OPERATIONS.iter().find(|o| **o == req.operation) else {
        return Err(Error::bad_request("unknown-operation", "no such operation"));
    };
    if !req.params.is_object() {
        return Err(Error::bad_request("request-invalid", "params is an object"));
    }
    if matches!(req.operation.as_str(), "smart-pool-create" | "pool-create")
        && req.params["encrypted"].as_bool() == Some(true)
    {
        let session_id = data_encoding::HEXLOWER.encode(&caller.session);
        req.params["prepActor"] = json!(caller.account);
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
    let record = state
        .system
        .call(Call::Plan {
            id: new_id(),
            operation: req.operation,
            params: req.params,
            actor: caller.account.clone(),
        })
        .await;
    let outcome = if record.is_ok() { "planned" } else { "refused" };
    audit(state, Some(caller.account), name, caller.client, outcome).await;
    operation(record?)
}

/// Submits a planned change; the digest names exactly what was reviewed.
pub(crate) async fn submit(
    state: &AppState,
    caller: Caller,
    id: String,
    req: OperationSubmit,
) -> Result<Operation> {
    valid_id(&id)?;
    let record = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: req.plan_sha256,
        })
        .await;
    if let Ok(ref raw) = record
        && let Ok(op) = operation(raw.clone())
        && op.operation == "app-install"
    {
        crate::storage::spawn_app_install_watcher(state.clone(), id);
    }
    let outcome = if record.is_ok() {
        "submitted"
    } else {
        "refused"
    };
    audit(
        state,
        Some(caller.account),
        "operation-submit",
        caller.client,
        outcome,
    )
    .await;
    operation(record?)
}

pub(crate) async fn status(state: &AppState, id: String) -> Result<Operation> {
    valid_id(&id)?;
    operation(state.system.call(Call::Status { id }).await?)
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
    let record = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: plan["planSha256"].as_str().unwrap_or_default().to_owned(),
        })
        .await?;
    Ok((id, record))
}
