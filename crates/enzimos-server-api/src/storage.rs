//! Storage pages and the plan → review → submit flow for privileged changes.
//! Administrators only. The root service plans and re-checks every change;
//! the API passes the reviewed plan's digest back unchanged.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Operation, OperationRequest, OperationSubmit, SnapshotSize, StorageOverview,
};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::random;
use crate::system::Call;

async fn smart_pools(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(
        state
            .system
            .call(Call::Query {
                name: "smart-pool-status".into(),
                params: json!({}),
            })
            .await?,
    ))
}

async fn forecast(
    State(state): State<AppState>,
    _admin: Admin,
    Path(kind): Path<String>,
    Json(params): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let name = match kind.as_str() {
        "recovery-kit" => "smart-pool-recovery-kit",
        "space" => "smart-pool-space",
        "failure-preview" => "smart-pool-failure-preview",
        "layout-preview" => "smart-pool-layout-preview",
        "repair-findings" => "smart-pool-repair-findings",
        _ => return Err(Error::bad_request("request-invalid", "unknown forecast")),
    };
    Ok(Json(
        state
            .system
            .call(Call::Query {
                name: name.into(),
                params,
            })
            .await?,
    ))
}

/// The operations the web UI may plan.
pub const OPERATIONS: &[&str] = &[
    "smart-folder-preset-set",
    "smart-folder-accept-conversion",
    "smart-folder-restore-retained",
    "smart-folder-share",
    "smart-folder-create",
    "smart-unsafe-folder-create",
    "smart-parity-folder-create",
    "smart-fast-mirror-folder-create",
    "smart-fast-mirror-replace",
    "smart-cache-attach",
    "smart-cache-replace",
    "smart-cache-detach",
    "smart-folder-snapshot",
    "smart-folder-delete",
    "smart-folder-restore-deleted",
    "smart-folder-purge-deleted",
    "smart-pool-schedule-set",
    "smart-pool-area-create",
    "smart-parity-set-create",
    "smart-parity-expand",
    "smart-parity-evacuate",
    "smart-parity-set-reshape",
    "smart-parity-set-scrub",
    "smart-parity-set-maintenance",
    "smart-pool-calibrate-disks",
    "smart-folder-device-change",
    "smart-pool-disk-add",
    "smart-fast-discard",
    "smart-pool-audit",
    "smart-pool-reassign-owners",
    "smart-pool-disk-remove",
    "smart-pool-disk-replace",
    "smart-pool-disk-rejoin",
    "smart-pool-grow",
    "smart-pool-import",
    "smart-pool-create",
    "smart-pool-adjudicate",
    "smart-pool-scrub",
    "smart-pool-destroy",
    "smart-pool-job-control",
    "pool-create",
    "pool-add",
    "pool-attach",
    "pool-remove-device",
    "pool-destroy",
    "disk-erase",
    "dataset-create",
    "import-readonly",
    "import-release",
    "import-adopt",
    "array-parity",
    "pool-check-set",
    "pool-check-run",
    "smart-test",
    "disk-burn-in",
    "disk-burn-in-stop",
    "smart-settings-set",
    "power-settings-set",
    "network-change",
    "vpn-set",
    "vpn-peer-remove",
    "disk-replace",
    "share-set",
    "share-remove",
    "share-group-set",
    "share-group-remove",
    "snapshot-policy-set",
    "snapshot-create",
    "dataset-change",
    "smb-options",
    "backups-setup",
    "apps-web-ports",
    "app-install",
    "app-update",
    "app-update-policy",
    "app-move",
    "app-configure",
    "app-remove",
    "app-control",
    "app-restore-retry",
    "system-update",
    "system-power",
    "system-rollback",
    "update-source",
    "vm-create",
    "vm-update",
    "vm-power",
    "vm-delete",
    "vm-snapshot",
    "vm-snapshot-rollback",
    "vm-snapshot-delete",
    "vm-clone",
    "vm-backup",
    "vm-backup-restore",
    "vm-backup-delete",
    "vm-library-setup",
    "vm-boot-options",
    "vm-usb-attach",
    "vm-usb-detach",
    "vm-import",
    "vm-media-delete",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/storage", get(overview))
        .route("/storage/mounts", post(mounts))
        .route("/storage/smart-pools", get(smart_pools))
        .route("/storage/smart-pools/{kind}", post(forecast))
        .route("/storage/snapshots", get(snapshots))
        .route("/storage/disks/{id}/smart", get(smart))
        .route("/storage/smart-settings", get(smart_settings))
        .route("/settings/power", get(power_settings))
        .route("/storage/burn-ins", get(burn_ins))
        .route("/operations", post(plan))
        .route("/operations/{id}", get(status))
        .route("/operations/{id}/submit", post(submit))
        .route("/storage/unraid/unlock", post(unlock_unraid))
        .route("/storage/unraid/lock", post(lock_unraid))
        .route("/storage/pools/{name}/unlock", post(unlock_pool))
        .route("/storage/datasets/unlock", post(unlock_dataset))
        .merge(
            Router::new()
                .route("/storage/encryption/prepare", post(encryption_prepare))
                .route("/storage/encryption/confirm", post(encryption_confirm))
                .route(
                    "/storage/pools/{name}/unlock-encrypted",
                    post(unlock_encrypted_pool),
                )
                .route("/storage/pools/{name}/reseal-tpm", post(reseal_pool_tpm))
                .route("/storage/pools/{name}/rotate-key", post(rotate_pool_key))
                .route(
                    "/storage/smart-pools/{name}/unlock",
                    post(unlock_encrypted_pool),
                )
                .route(
                    "/storage/smart-pools/{name}/rotate-key",
                    post(rotate_pool_key),
                )
                .route("/storage/pools/recover-zfs", post(recover_zfs_pool))
                .route(
                    "/storage/replication/restore-encrypted",
                    post(restore_encrypted_replica),
                )
                .layer(axum::middleware::from_fn(secret_route_guard)),
        )
}

/// Middleware on all secret-bearing routes:
/// 1. Verifies runtime secret-handling hardening (swap, dumpable, RLIMIT_CORE) in the API process.
/// 2. Forces `Cache-Control: no-store` on EVERY response, including 4xx/5xx errors.
async fn secret_route_guard(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if let Err(e) = enzimos_server_system::storage::encryption::check_secret_environment() {
        let mut resp = Error::bad_request(e.0, e.1).into_response();
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return resp;
    }
    let mut resp = next.run(req).await;
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_store_json(value: serde_json::Value) -> Response {
    let mut resp = Json(value).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn valid_pool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptionPrepareRequest {
    #[serde(default)]
    passphrase: Option<String>,
}

async fn encryption_prepare(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<EncryptionPrepareRequest>,
) -> Result<Response> {
    if let Some(p) = &req.passphrase
        && p.len() > 512
    {
        return Err(Error::bad_request(
            "request-invalid",
            "passphrase must be at most 512 bytes",
        ));
    }
    let session_id = data_encoding::HEXLOWER.encode(&signed_in.token_hash);
    let result = state
        .system
        .call(Call::Query {
            name: "encryption-prepare".into(),
            params: json!({
                "actor": signed_in.account.name,
                "sessionId": session_id,
                "passphrase": req.passphrase,
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "encryption-prepare",
        client,
        outcome,
    )
    .await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptionConfirmRequest {
    prep_id: String,
    last_two_groups: String,
}

async fn encryption_confirm(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<EncryptionConfirmRequest>,
) -> Result<Response> {
    let session_id = data_encoding::HEXLOWER.encode(&signed_in.token_hash);
    let result = state
        .system
        .call(Call::Query {
            name: "encryption-confirm".into(),
            params: json!({
                "prepId": req.prep_id,
                "actor": signed_in.account.name,
                "sessionId": session_id,
                "lastTwoGroups": req.last_two_groups,
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "encryption-confirm",
        client,
        outcome,
    )
    .await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptedUnlockRequest {
    secret: String,
}

async fn unlock_encrypted_pool(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    route: axum::extract::MatchedPath,
    Path(name): Path<String>,
    Json(req): Json<EncryptedUnlockRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    if req.secret.is_empty() || req.secret.len() > 512 {
        return Err(Error::bad_request(
            "request-invalid",
            "secret must be 1 to 512 bytes",
        ));
    }
    let smart = route.as_str().contains("/smart-pools/");
    let query = if smart {
        "smart-pool-unlock"
    } else {
        "pool-unlock"
    };
    let result = state
        .system
        .call(Call::Query {
            name: query.into(),
            params: json!({ (if smart {"pool"} else {"name"}): name, "secret": req.secret }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(&state, Some(signed_in.account.name), query, client, outcome).await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResealTpmRequest {
    recovery_key: String,
}

async fn reseal_pool_tpm(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<ResealTpmRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let result = state
        .system
        .call(Call::Query {
            name: "pool-reseal-tpm".into(),
            params: json!({ "name": name, "recoveryKey": req.recovery_key }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "pool-reseal-tpm",
        client,
        outcome,
    )
    .await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RotateKeyRequest {
    new_recovery_key: Option<String>,
    recovery_key: String,
    #[serde(default)]
    prep_id: Option<String>,
    #[serde(default = "default_true")]
    rotate_wrapping_key: bool,
    #[serde(default)]
    retire_passphrase: bool,
    #[serde(default)]
    retire_tpm: bool,
    #[serde(default)]
    current_passphrase: Option<String>,
}

fn default_true() -> bool {
    true
}

async fn rotate_pool_key(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    route: axum::extract::MatchedPath,
    Path(name): Path<String>,
    Json(req): Json<RotateKeyRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let session_id = data_encoding::HEXLOWER.encode(&signed_in.token_hash);
    let smart = route.as_str().contains("/smart-pools/");
    let query = if smart {
        "smart-pool-rotate-key"
    } else {
        "pool-rotate-key"
    };
    let result = state
        .system
        .call(Call::Query {
            name: query.into(),
            params: json!({
                (if smart {"pool"} else {"name"}): name,
                "newRecoveryKey":req.new_recovery_key,
                "recoveryKey": req.recovery_key,
                "prepId": req.prep_id,
                "prepActor": signed_in.account.name,
                "prepSession": session_id,
                "rotateWrappingKey": req.rotate_wrapping_key,
                "retirePassphrase": req.retire_passphrase,
                "retireTpm": req.retire_tpm,
                "currentPassphrase": req.current_passphrase,
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(&state, Some(signed_in.account.name), query, client, outcome).await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoverZfsRequest {
    pool: String,
    recovery_key: String,
}

async fn recover_zfs_pool(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<RecoverZfsRequest>,
) -> Result<Response> {
    if !valid_pool_name(&req.pool) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let result = state
        .system
        .call(Call::Query {
            name: "pool-recover-zfs".into(),
            params: json!({ "pool": req.pool, "recoveryKey": req.recovery_key }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "pool-recover-zfs",
        client,
        outcome,
    )
    .await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreEncryptedReplicaRequest {
    replica_dataset: String,
    snapshot: String,
    dest_pool: String,
    restore_name: String,
    recovery_key: String,
}

async fn restore_encrypted_replica(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<RestoreEncryptedReplicaRequest>,
) -> Result<Response> {
    let result = state
        .system
        .call(Call::Query {
            name: "replication-restore-encrypted".into(),
            params: json!({
                "replicaDataset": req.replica_dataset,
                "snapshot": req.snapshot,
                "destPool": req.dest_pool,
                "restoreName": req.restore_name,
                "recoveryKey": req.recovery_key,
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "replication-restore-encrypted",
        client,
        outcome,
    )
    .await;
    Ok(no_store_json(result?))
}

/// An encrypted disk passphrase. It goes straight to the root service and
/// is neither logged nor stored.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnlockRequest {
    passphrase: String,
    /// For an Unraid array: unlock for adoption rather than a read-only
    /// import.
    #[serde(default)]
    writable: bool,
}

async fn unlock(
    state: &AppState,
    account: String,
    client: String,
    target: String,
    req: UnlockRequest,
) -> Result<Json<serde_json::Value>> {
    if req.passphrase.is_empty() || req.passphrase.len() > 512 {
        return Err(Error::bad_request(
            "request-invalid",
            "the passphrase is 1 to 512 bytes",
        ));
    }
    let result = state
        .system
        .call(Call::UnlockDisks {
            target,
            passphrase: req.passphrase,
            writable: req.writable,
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(state, Some(account), "disks-unlock", client, outcome).await;
    Ok(Json(result?))
}

async fn unlock_unraid(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<UnlockRequest>,
) -> Result<Json<serde_json::Value>> {
    unlock(&state, signed_in.account.name, client, "unraid".into(), req).await
}

async fn unlock_pool(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<UnlockRequest>,
) -> Result<Json<serde_json::Value>> {
    let valid = name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !valid {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    unlock(
        &state,
        signed_in.account.name,
        client,
        format!("pool:{name}"),
        req,
    )
    .await
}

#[derive(Deserialize)]
struct DatasetUnlockRequest {
    dataset: String,
    passphrase: String,
}

/// Unlocks an encrypted dataset of an imported ZFS pool with its passphrase
/// or hex key, which goes straight to the root service.
async fn unlock_dataset(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<DatasetUnlockRequest>,
) -> Result<Json<serde_json::Value>> {
    let valid = !req.dataset.is_empty()
        && req.dataset.len() <= 255
        && req
            .dataset
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/ ".contains(&b));
    if !valid {
        return Err(Error::bad_request("request-invalid", "not a dataset name"));
    }
    let target = format!("dataset:{}", req.dataset);
    unlock(
        &state,
        signed_in.account.name,
        client,
        target,
        UnlockRequest {
            passphrase: req.passphrase,
            writable: false,
        },
    )
    .await
}

async fn lock_unraid(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
) -> Result<axum::http::StatusCode> {
    let result = state
        .system
        .call(Call::LockDisks {
            target: "unraid".into(),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "disks-lock",
        client,
        outcome,
    )
    .await;
    result?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// `GET /api/v1/storage/disks/{id}/smart`: the disk's attribute table and
/// self-test log.
async fn smart(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>> {
    if id.len() > 200 || id.contains('/') {
        return Err(Error::bad_request("request-invalid", "not a disk id"));
    }
    Ok(Json(
        state
            .system
            .call(Call::Query {
                name: "smart".into(),
                params: json!({ "disk": id }),
            })
            .await?,
    ))
}

/// `GET /api/v1/storage/smart-settings`: SMART schedules and temperature limits.
async fn smart_settings(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(state.system.query("smart-settings").await?))
}

/// `GET /api/v1/storage/burn-ins`: running and finished disk burn-ins.
async fn burn_ins(State(state): State<AppState>, _admin: Admin) -> Result<Json<serde_json::Value>> {
    Ok(Json(state.system.query("burn-ins").await?))
}

async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<StorageOverview>> {
    let answer = state.system.query("storage").await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
    ))
}

#[derive(Deserialize)]
struct DatasetQuery {
    dataset: Option<String>,
}

async fn snapshots(
    State(state): State<AppState>,
    _admin: Admin,
    Query(q): Query<DatasetQuery>,
) -> Result<Json<Vec<SnapshotSize>>> {
    let answer = state
        .system
        .call(Call::Query {
            name: "snapshots".into(),
            params: json!({ "dataset": q.dataset }),
        })
        .await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
    ))
}

fn operation(record: serde_json::Value) -> Result<Json<Operation>> {
    Ok(Json(
        serde_json::from_value(record).map_err(Error::internal)?,
    ))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

async fn plan(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(mut req): Json<OperationRequest>,
) -> Result<Json<Operation>> {
    let Some(name) = OPERATIONS.iter().find(|o| **o == req.operation) else {
        return Err(Error::bad_request("unknown-operation", "no such operation"));
    };
    if !req.params.is_object() {
        return Err(Error::bad_request("request-invalid", "params is an object"));
    }
    if matches!(req.operation.as_str(), "smart-pool-create" | "pool-create")
        && req.params["encrypted"].as_bool() == Some(true)
    {
        let session_id = data_encoding::HEXLOWER.encode(&signed_in.token_hash);
        req.params["prepActor"] = json!(signed_in.account.name);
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
    let id: String = random::bytes::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let record = state
        .system
        .call(Call::Plan {
            id,
            operation: req.operation.clone(),
            params: req.params,
            actor: signed_in.account.name.clone(),
        })
        .await;
    let outcome = if record.is_ok() { "planned" } else { "refused" };
    audit(&state, Some(signed_in.account.name), name, client, outcome).await;
    operation(record?)
}

async fn submit(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<OperationSubmit>,
) -> Result<Json<Operation>> {
    if !valid_id(&id) {
        return Err(Error::bad_request("request-invalid", "not an operation id"));
    }
    let record = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: req.plan_sha256,
        })
        .await;
    if let Ok(ref raw) = record
        && let Ok(op) = serde_json::from_value::<Operation>(raw.clone())
        && op.operation == "app-install"
    {
        spawn_app_install_watcher(state.clone(), id);
    }
    let outcome = if record.is_ok() {
        "submitted"
    } else {
        "refused"
    };
    audit(
        &state,
        Some(signed_in.account.name),
        "operation-submit",
        client,
        outcome,
    )
    .await;
    operation(record?)
}

async fn status(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
) -> Result<Json<Operation>> {
    if !valid_id(&id) {
        return Err(Error::bad_request("request-invalid", "not an operation id"));
    }
    operation(state.system.call(Call::Status { id }).await?)
}

/// `GET /api/v1/settings/power`: the power button, disk spin-down, and
/// which spinning disks sleep now.
async fn power_settings(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(state.system.query("power-settings").await?))
}

async fn mounts(
    State(state): State<AppState>,
    _admin: Admin,
    Json(request): Json<serde_json::Value>,
) -> Result<Response> {
    let reply = state
        .system
        .call(Call::Mounts(crate::system::MountRequest(request)))
        .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response())
}

fn format_install_failure_body(op: &Operation) -> String {
    let code = op.error.as_deref().unwrap_or("install-failed");
    let detail = op
        .result
        .get("detail")
        .and_then(serde_json::Value::as_str)
        .or_else(|| op.result.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match detail {
        Some(d) => format!("{code}: {d}"),
        None => code.to_owned(),
    }
}

fn spawn_app_install_watcher(state: AppState, id: String) {
    tokio::spawn(async move {
        use enzimos_server_protocol::{NotificationLevel, OperationState};
        for _ in 0..300 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let Ok(raw) = state.system.call(Call::Status { id: id.clone() }).await else {
                break;
            };
            let Ok(op) = serde_json::from_value::<Operation>(raw) else {
                break;
            };
            let app_id = op.plan["id"].as_str().unwrap_or("app").to_owned();
            let app_name = op.plan["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&app_id)
                .to_owned();
            let key = format!("app-install:{app_id}");
            match op.state {
                OperationState::Completed => {
                    let _ = crate::inbox::clear(&state, key).await;
                    break;
                }
                OperationState::Failed | OperationState::Uncertain => {
                    let title = format!("{app_name} failed to install");
                    let body = format_install_failure_body(&op);
                    let at = state.now();
                    let k = key.clone();
                    if let Ok((notification, _)) = state
                        .store
                        .run(move |conn| {
                            crate::inbox::record(
                                conn,
                                at,
                                "apps",
                                Some(&k),
                                NotificationLevel::Error,
                                &title,
                                &body,
                            )
                        })
                        .await
                    {
                        let _ = state
                            .updates
                            .send(crate::dashboard::Update::Notification(notification));
                    }
                    break;
                }
                OperationState::Planned | OperationState::Queued | OperationState::Running => continue,
                OperationState::Cancelled => break,
            }
        }
    });
}

#[cfg(test)]
mod app_install_failure_tests {
    use super::format_install_failure_body;
    use enzimos_server_protocol::{Operation, OperationState};
    use serde_json::json;

    #[test]
    fn install_failure_body_includes_error_code_and_detail() {
        let op = Operation {
            id: "op1".into(),
            operation: "app-install".into(),
            state: OperationState::Failed,
            plan: json!({"id": "uptime-kuma", "name": "Uptime Kuma"}),
            plan_sha256: "abc".into(),
            progress: "app-health".into(),
            result: json!({"detail": "unhealthy after 300 s"}),
            error: Some("app-unhealthy".into()),
        };
        assert_eq!(
            format_install_failure_body(&op),
            "app-unhealthy: unhealthy after 300 s"
        );
    }
}
