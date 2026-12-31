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
use crate::operations::{self, Caller};
use crate::system::Call;

async fn smart_pools(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<serde_json::Value>> {
    let mut status = state
        .system
        .call(Call::Query {
            name: "smart-pool-status".into(),
            params: json!({}),
        })
        .await?;
    let pools = status.get_mut("pools").and_then(|p| p.as_array_mut());
    for pool in pools.into_iter().flatten() {
        if crate::dashboard::assess_smart_pool(pool).is_some_and(|a| a.settling) {
            pool["settling"] = json!(true);
        }
    }
    Ok(Json(status))
}

async fn forecast(
    State(state): State<AppState>,
    _admin: Admin,
    Path(kind): Path<String>,
    Json(params): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let name = match kind.as_str() {
        "recovery-kit" => "smart-pool-recovery-kit",
        "found" => "smart-pool-found",
        "space" => "smart-pool-space",
        "failure-preview" => "smart-pool-failure-preview",
        "layout-preview" => "smart-pool-layout-preview",
        "repair-findings" => "smart-pool-repair-findings",
        _ => return Err(Error::bad_request("request-invalid", "unknown forecast")),
    };
    let data = state
        .system
        .call(Call::Query {
            name: name.into(),
            params,
        })
        .await?;
    Ok(Json(if kind == "found" {
        crate::smart_restore::found(&state.store, data).await?
    } else {
        data
    }))
}

#[derive(Clone, Copy)]
pub enum Confirm {
    /// An administrator's session.
    Session,
    /// Also the administrator's password, each time.
    Password,
    /// The password if the plan calls for it.
    PasswordIf(fn(&serde_json::Value) -> bool),
}
use Confirm::{Password, PasswordIf, Session};

fn deletes_the_folder(plan: &serde_json::Value) -> bool {
    plan["action"] == "delete"
}

fn may_damage_files(plan: &serde_json::Value) -> bool {
    plan["params"]["acceptDamage"] == true
}

fn may_erase_good_copies(plan: &serde_json::Value) -> bool {
    plan["reservation"]["mayHoldCopies"] == true
}

fn saves_on_one_side(plan: &serde_json::Value) -> bool {
    plan["params"]["on"] != false
}

/// The operations the web UI may plan. What permanently deletes a pool, a
/// disk's contents or a folder needs the password.
pub const OPERATIONS: &[(&str, Confirm)] = &[
    ("smart-folder-preset-set", Session),
    ("smart-folder-accept-conversion", Session),
    ("smart-folder-restore-retained", Session),
    ("smart-folder-share", Session),
    ("smart-folder-create", Session),
    ("smart-unsafe-folder-create", Session),
    ("smart-parity-folder-create", Session),
    ("smart-fast-mirror-folder-create", Session),
    ("smart-fast-mirror-replace", Session),
    ("smart-fast-mirror-one-side", PasswordIf(saves_on_one_side)),
    ("smart-cache-attach", Session),
    ("smart-cache-replace", Session),
    ("smart-cache-detach", Session),
    ("smart-folder-snapshot", Session),
    ("smart-folder-snapshot-policy-set", Session),
    ("smart-folder-snapshot-delete", Session),
    ("smart-folder-delete", Session),
    ("smart-folder-restore-deleted", Session),
    ("smart-folder-purge-deleted", Password),
    ("smart-pool-schedule-set", Session),
    ("smart-pool-area-create", Session),
    ("smart-parity-set-create", Session),
    ("smart-parity-expand", Session),
    ("smart-parity-evacuate", Session),
    ("smart-parity-set-reshape", Session),
    ("smart-parity-set-scrub", Session),
    ("smart-parity-set-maintenance", Session),
    ("smart-pool-calibrate-disks", Session),
    ("smart-folder-device-change", Session),
    ("smart-pool-disk-add", PasswordIf(may_erase_good_copies)),
    ("smart-fast-discard", Password),
    ("smart-pool-audit", Session),
    ("smart-pool-reassign-owners", Session),
    ("smart-pool-disk-remove", Session),
    ("smart-pool-disk-replace", PasswordIf(may_damage_files)),
    ("smart-pool-disk-rejoin", Session),
    ("smart-pool-disk-reuse", Session),
    ("smart-pool-grow", Session),
    ("smart-pool-import", Session),
    ("smart-pool-create", Session),
    ("smart-pool-adjudicate", Session),
    ("smart-pool-scrub", Session),
    ("smart-pool-destroy", Password),
    ("smart-pool-job-control", Session),
    ("pool-create", Session),
    ("pool-add", Session),
    ("pool-attach", Session),
    ("pool-remove-device", Session),
    ("pool-destroy", Password),
    ("disk-erase", Password),
    ("dataset-create", Session),
    ("import-readonly", Session),
    ("import-release", Session),
    ("import-adopt", Session),
    ("pool-import", Session),
    ("cache-adopt", Session),
    ("array-parity", Session),
    ("array-release", Session),
    ("share-files-open", Session),
    ("share-files-undo", Session),
    ("pool-check-set", Session),
    ("pool-check-run", Session),
    ("array-not-restored-dismiss", Session),
    ("smart-test", Session),
    ("disk-burn-in", Session),
    ("disk-burn-in-stop", Session),
    ("smart-settings-set", Session),
    ("power-settings-set", Session),
    ("network-change", Session),
    ("vpn-set", Session),
    ("vpn-peer-remove", Session),
    ("disk-replace", Session),
    ("pool-use-disks", Session),
    ("pool-open-read-only", Session),
    ("pool-close-read-only", Session),
    ("share-set", Session),
    ("share-remove", Session),
    ("share-group-set", Session),
    ("share-group-remove", Session),
    ("snapshot-policy-set", Session),
    ("snapshot-create", Session),
    ("dataset-change", PasswordIf(deletes_the_folder)),
    ("smb-options", Session),
    ("backups-setup", Session),
    ("apps-web-ports", Session),
    ("app-install", Session),
    ("app-update", Session),
    ("app-update-policy", Session),
    ("app-move", Session),
    ("app-configure", Session),
    ("app-remove", Session),
    ("app-control", Session),
    ("app-restore-retry", Session),
    ("system-update", Session),
    ("system-power", Session),
    ("system-rollback", Session),
    ("update-source", Session),
    ("vm-create", Session),
    ("vm-update", Session),
    ("vm-power", Session),
    ("vm-delete", Session),
    ("vm-snapshot", Session),
    ("vm-snapshot-rollback", Session),
    ("vm-snapshot-delete", Session),
    ("vm-clone", Session),
    ("vm-backup", Session),
    ("vm-backup-restore", Session),
    ("vm-backup-delete", Session),
    ("vm-library-setup", Session),
    ("vm-boot-options", Session),
    ("vm-usb-attach", Session),
    ("vm-usb-detach", Session),
    ("vm-import", Session),
    ("vm-media-delete", Session),
    ("vm-disk-free", Session),
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/storage", get(overview))
        .route("/storage/mounts", post(mounts))
        .route("/storage/smart-pools", get(smart_pools))
        .route("/storage/smart-pools/{kind}", post(forecast))
        .route("/storage/snapshots", get(snapshots))
        .route("/storage/disks/{id}/smart", get(smart))
        .route("/storage/pools/{name}/not-restored", get(not_restored))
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
                .route(
                    "/storage/pools/{name}/passphrase",
                    post(set_pool_passphrase),
                )
                .route("/storage/pools/{name}/replace-key", post(pool_replace_key))
                .route("/storage/pools/{name}/array-key", post(array_key))
                .route("/storage/pools/{name}/rotate-key", post(rotate_pool_key))
                .route(
                    "/storage/smart-pools/{name}/unlock",
                    post(unlock_encrypted_pool),
                )
                .route(
                    "/storage/smart-pools/{name}/rotate-key",
                    post(rotate_pool_key),
                )
                .route("/storage/imports/{candidate}/key", post(import_key))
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
    /// Only to read its files, while a disk of the mirror is missing.
    #[serde(default)]
    read_only: bool,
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
            params: json!({ (if smart {"pool"} else {"name"}): name, "secret": req.secret, "readOnly": req.read_only }),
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
struct SetPassphraseRequest {
    recovery_key: String,
    passphrase: String,
}

async fn set_pool_passphrase(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<SetPassphraseRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let query = "pool-set-passphrase";
    let result = state
        .system
        .call(Call::Query {
            name: query.into(),
            params: json!({ "name": name, "recoveryKey": req.recovery_key, "passphrase": req.passphrase }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(&state, Some(signed_in.account.name), query, client, outcome).await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplaceKeyRequest {
    old: String,
    recovery_key: String,
    #[serde(default)]
    passphrase: Option<String>,
}

async fn pool_replace_key(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<ReplaceKeyRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let query = "pool-replace-key";
    let result = state
        .system
        .call(Call::Query {
            name: query.into(),
            params: json!({
                "name": name,
                "old": req.old,
                "recoveryKey": req.recovery_key,
                "passphrase": req.passphrase,
                "actor": signed_in.account.name,
                "sessionId": data_encoding::HEXLOWER.encode(&signed_in.token_hash),
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(&state, Some(signed_in.account.name), query, client, outcome).await;
    Ok(no_store_json(result?))
}

#[derive(Deserialize)]
struct ArrayKeyRequest {
    passphrase: String,
}

async fn array_key(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(name): Path<String>,
    Json(req): Json<ArrayKeyRequest>,
) -> Result<Response> {
    if !valid_pool_name(&name) {
        return Err(Error::bad_request("request-invalid", "not a pool name"));
    }
    let query = "array-key";
    let result = state
        .system
        .call(Call::Query {
            name: query.into(),
            params: json!({
                "name": name,
                "passphrase": req.passphrase,
                "actor": signed_in.account.name,
                "sessionId": data_encoding::HEXLOWER.encode(&signed_in.token_hash),
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(&state, Some(signed_in.account.name), query, client, outcome).await;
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
struct ImportKeyRequest {
    recovery_key: zeroize::Zeroizing<String>,
}

/// Which pool a recovery key opens. The root service holds the key for the import.
async fn import_key(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(candidate): Path<String>,
    Json(req): Json<ImportKeyRequest>,
) -> Result<Response> {
    if req.recovery_key.is_empty() || req.recovery_key.len() > 512 {
        return Err(Error::bad_request(
            "request-invalid",
            "the key is 1 to 512 bytes",
        ));
    }
    let result = state
        .system
        .call(Call::Query {
            name: "import-key".into(),
            params: json!({
                "candidate": candidate,
                "recoveryKey": *req.recovery_key,
                "actor": signed_in.account.name,
                "sessionId": data_encoding::HEXLOWER.encode(&signed_in.token_hash),
            }),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "import-key",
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
    passphrase: zeroize::Zeroizing<String>,
    /// For an Unraid array: unlock for adoption rather than a read-only import.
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
            passphrase: crate::system::Private(req.passphrase),
            writable: req.writable,
        })
        .await;
    let outcome = if result.as_ref().is_ok_and(|v| v.get("code").is_none()) {
        "ok"
    } else {
        "refused"
    };
    audit(state, Some(account), "disks-unlock", client, outcome).await;
    Ok(Json(result?))
}

async fn unlock_unraid(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<UnlockRequest>,
) -> Result<(axum::http::StatusCode, Json<serde_json::Value>)> {
    let target = if req.writable {
        format!(
            "unraid:{}:{}",
            data_encoding::HEXLOWER.encode(&signed_in.token_hash),
            signed_in.account.name
        )
    } else {
        "unraid".into()
    };
    let body = unlock(&state, signed_in.account.name, client, target, req).await?;
    let status = if body.0.get("code").is_some() {
        axum::http::StatusCode::CONFLICT
    } else {
        axum::http::StatusCode::OK
    };
    Ok((status, body))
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
    passphrase: zeroize::Zeroizing<String>,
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

/// `GET /api/v1/storage/disks/{id}/smart`: the disk's attribute table and self-test log. `GET
/// /api/v1/storage/pools/{name}/not-restored`: the files that could not be brought back when a
/// disk was replaced, one on each line.
async fn not_restored(
    State(state): State<AppState>,
    _admin: Admin,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>> {
    let name = Call::Query {
        name: "array-not-restored".into(),
        params: json!({ "pool": name }),
    };
    Ok(Json(state.system.call(name).await?))
}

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

async fn plan(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<OperationRequest>,
) -> Result<Json<Operation>> {
    let caller = Caller {
        signed_in,
        client,
        agent: None,
    };
    Ok(Json(operations::plan(&state, caller, req).await?))
}

async fn submit(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<OperationSubmit>,
) -> Result<Json<Operation>> {
    let caller = Caller {
        signed_in,
        client,
        agent: None,
    };
    Ok(Json(operations::submit(&state, caller, id, req).await?))
}

#[derive(Deserialize)]
struct StatusOptions {
    #[serde(default)]
    wait: bool,
}

async fn status(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
    Query(options): Query<StatusOptions>,
) -> Result<Json<Operation>> {
    Ok(Json(
        operations::read_status(&state, id, options.wait).await?,
    ))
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
    let detail = op
        .result
        .get("detail")
        .and_then(serde_json::Value::as_str)
        .or_else(|| op.result.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    detail
        .unwrap_or("Open Apps to check the installation and try again.")
        .to_owned()
}

pub(crate) fn spawn_app_install_watcher(state: AppState, id: String) {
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
                OperationState::Planned | OperationState::Queued | OperationState::Running => {
                    continue;
                }
                OperationState::Cancelled => break,
            }
        }
    });
}
