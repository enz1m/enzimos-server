//! Pairing and paired devices.
//!
//! A desktop signs in with a server account, the server shows a six-digit
//! code to that account's open sessions, to administrators and on its
//! console, and the person types the code on the desktop. The two sides run
//! the handshake in [`enzimos_pairing`]; the server then signs the
//! desktop's certificate request with the device authority. From then on the
//! desktop authenticates with that certificate. Removing a device makes its
//! certificate useless at once, because every request looks the device up.

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use data_encoding::BASE64;
use enzimos_pairing as pairing;
use enzimos_server_protocol::{
    BackupRepository, Device, DeviceCredentials, DeviceFeature, DeviceInfo, DeviceList,
    DeviceQuota, DeviceShare, DeviceSharesResponse, LINK_VERSION, LINK_VERSION_HEADER,
    PAIRING_CONTEXT, PairingAnswer, PairingExchange, PairingFinish, PairingResult, PairingStart,
    PairingStarted, PendingPairing, Role, ShareAccessState, ShareHealth, ShareLayoutKind,
    SharePoolKind, ShareProtection, ShareProtectionLevel,
};
use tokio_stream::Stream;

use crate::auth::{Client, SignedIn, audit, totp, valid_name};
use crate::dashboard::Update;
use crate::error::{Error, Result};
use crate::serve::PeerCertificate;
use crate::store::{self, AccountRow, DeviceRow};
use crate::{AppState, random};

/// Starts a pairing for `account` and returns its id, code and expiry. An
/// `internal` one is made for a linked server and is not shown anywhere.
pub(crate) fn begin(
    state: &AppState,
    account: &AccountRow,
    device_name: String,
    server_link: bool,
    internal: bool,
) -> Result<(String, String, i64)> {
    let id = random::token();
    let code = format!(
        "{:06}",
        u32::from_le_bytes(random::bytes::<4>()) % 1_000_000
    );
    let expires_at = state.now() + PAIRING_SECONDS;
    let mut pairings = state.pairings.lock().expect("pairing lock");
    prune(state, &mut pairings);
    if pairings
        .values()
        .filter(|p| p.account_id == account.id)
        .count()
        >= PAIRINGS_PER_ACCOUNT
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "too-many-pairings",
            "finish or let other pairings expire first",
        ));
    }
    let pairing = Pairing {
        account_id: account.id,
        account: account.name.clone(),
        device_name,
        code: code.clone(),
        expires_at,
        keys: None,
        exchanged: false,
        server_link,
        internal,
    };
    let view = (!internal).then(|| pending_view(&id, &pairing));
    pairings.insert(id.clone(), pairing);
    show_on_console(state, &pairings);
    drop(pairings);
    if let Some(view) = view {
        let _ = state.updates.send(Update::Pairing(view));
    }
    Ok((id, code, expires_at))
}

/// A code is valid this long.
pub const PAIRING_SECONDS: i64 = 5 * 60;
/// Pairings one account may have waiting at once.
const PAIRINGS_PER_ACCOUNT: usize = 3;
/// How long a device may delete old backups after an administrator allows it.
pub const CLEANUP_SECONDS: i64 = 60 * 60;
/// The file in the console directory that shows the current code.
pub const CONSOLE_FILE: &str = "pairing";

/// A pairing waiting for its code or for the device's certificate request.
pub struct Pairing {
    account_id: i64,
    account: String,
    device_name: String,
    code: String,
    expires_at: i64,
    /// The keys after the one exchange this code allows.
    keys: Option<pairing::ServerKeys>,
    exchanged: bool,
    /// Another server is linking to this one (the `peer` feature).
    server_link: bool,
    /// This server made the pairing to hand its code to a linked server
    /// itself; nobody types it, so it is not shown.
    internal: bool,
}

pub type Pairings = HashMap<String, Pairing>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/pairing", post(start))
        .route("/pairing/{id}/exchange", post(exchange))
        .route("/pairing/{id}/finish", post(finish))
        .route("/pairing/{id}", axum::routing::delete(cancel))
        .route("/devices", get(list))
        .route("/devices/{id}", axum::routing::delete(remove))
        .route(
            "/devices/{id}/cleanup",
            post(allow_cleanup).delete(stop_cleanup),
        )
        .route("/devices/{id}/quota", axum::routing::put(set_quota))
        .route("/device", get(info).delete(unpair_self))
        .route("/device/features", axum::routing::put(set_features))
        .route("/device/shares", get(device_shares))
        .route("/device/events", get(device_events))
}

/// The oldest link version of a client this server works with.
const OLDEST_CLIENT: u32 = 1;

/// Refuses a computer or linked server that needs an update first.
fn supported(headers: &HeaderMap) -> Result<()> {
    let version = headers
        .get(LINK_VERSION_HEADER)
        .and_then(|v| v.to_str().ok()?.parse::<u32>().ok())
        .unwrap_or(1);
    if version < OLDEST_CLIENT {
        return Err(Error::new(
            StatusCode::UPGRADE_REQUIRED,
            "client-too-old",
            "this computer or server needs an update first",
        ));
    }
    Ok(())
}

/// A client this server works with. In a handler it comes before the body,
/// which an unsupported client may send in another form.
pub struct SupportedClient;

impl<S: Sync> FromRequestParts<S> for SupportedClient {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self> {
        supported(&parts.headers).map(|()| SupportedClient)
    }
}

fn pending_view(id: &str, p: &Pairing) -> PendingPairing {
    PendingPairing {
        id: id.to_owned(),
        account: p.account.clone(),
        device_name: p.device_name.clone(),
        code: pairing::format_code(&p.code),
        expires_at: p.expires_at,
        server_link: p.server_link,
    }
}

/// Drops expired pairings and keeps the console's copy of the newest code.
fn prune(state: &AppState, pairings: &mut Pairings) {
    let now = state.now();
    let expired: Vec<String> = pairings
        .iter()
        .filter(|(_, p)| p.expires_at <= now)
        .map(|(id, _)| id.clone())
        .collect();
    for id in expired {
        pairings.remove(&id);
        let _ = state.updates.send(Update::PairingDone(id));
    }
    show_on_console(state, pairings);
}

fn show_on_console(state: &AppState, pairings: &Pairings) {
    let Some(dir) = state.console_dir.as_ref() else {
        return;
    };
    let path = dir.join(CONSOLE_FILE);
    let newest = pairings
        .iter()
        .filter(|(_, p)| !p.exchanged && !p.internal)
        .max_by_key(|(_, p)| p.expires_at);
    match newest {
        Some((id, p)) => {
            let body = serde_json::to_string(&pending_view(id, p)).unwrap_or_default();
            if let Err(e) = crate::write_file(&path, &body, 0o640) {
                tracing::warn!(message = e.message, "pairing code not shown on the console");
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn clean_device_name(name: &str) -> Result<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(Error::bad_request(
            "invalid-name",
            "a device name has 1 to 64 characters",
        ));
    }
    Ok(name.to_owned())
}

async fn start(
    State(state): State<AppState>,
    Client(client): Client,
    _: SupportedClient,
    Json(req): Json<PairingStart>,
) -> Result<(StatusCode, Json<PairingStarted>)> {
    let name = req.name.trim().to_ascii_lowercase();
    let device_name = clean_device_name(&req.device_name)?;
    let keys = vec![format!("account:{name}"), format!("client:{client}")];
    let now = state.now();
    let wait = state.limiter.wait(&keys, now);
    if wait > 0 {
        return Err(Error::too_many(wait as u64));
    }
    let lookup = name.clone();
    let account = if valid_name(&name) {
        state
            .store
            .run(move |conn| store::account_by_name(conn, &lookup))
            .await?
    } else {
        None
    };
    let stored = account.as_ref().map(|a| a.password_hash.clone());
    let known = account.as_ref().map(|a| a.name.clone());
    let ok = state.hasher.verify(req.password, stored).await?;
    let account = account.filter(|a| ok && !a.disabled);
    let account = match account {
        Some(account) if second_factor_ok(&state, &account, req.totp_code.as_deref()).await? => {
            account
        }
        Some(account) if account.totp_secret.is_some() && req.totp_code.is_none() => {
            return Err(Error::new(
                StatusCode::UNAUTHORIZED,
                "totp-required",
                "this account needs its second factor",
            ));
        }
        _ => {
            state.limiter.fail(&keys, now);
            audit(&state, known, "pairing-start", client, "wrong-password").await;
            return Err(Error::new(
                StatusCode::UNAUTHORIZED,
                "wrong-credentials",
                "wrong name or password",
            ));
        }
    };
    state.limiter.succeed(&keys);
    if req.server_link && account.role != Role::Admin {
        return Err(Error::forbidden(
            "only an administrator can link another server",
        ));
    }
    let (id, _, expires_at) = begin(&state, &account, device_name, req.server_link, false)?;
    audit(&state, Some(account.name), "pairing-start", client, "ok").await;
    Ok((
        StatusCode::CREATED,
        Json(PairingStarted {
            pairing_id: id,
            server: state.name(),
            expires_at,
        }),
    ))
}

async fn second_factor_ok(
    state: &AppState,
    account: &AccountRow,
    code: Option<&str>,
) -> Result<bool> {
    let Some(secret) = account.totp_secret.clone() else {
        return Ok(true);
    };
    let Some(code) = code else {
        return Ok(false);
    };
    let Some(step) = totp::matching_step(&secret, code, state.now()) else {
        return Ok(false);
    };
    let id = account.id;
    state
        .store
        .run(move |conn| store::claim_totp_step(conn, id, step))
        .await
}

fn ca_fingerprint(state: &AppState) -> Result<String> {
    state
        .pki
        .as_ref()
        .ok_or_else(|| {
            Error::new(
                StatusCode::NOT_FOUND,
                "no-tls",
                "this server is not serving HTTPS",
            )
        })?
        .ca_fingerprint()
}

fn decode(value: &str) -> Result<Vec<u8>> {
    BASE64
        .decode(value.as_bytes())
        .map_err(|_| Error::bad_request("bad-request", "not base64"))
}

fn no_pairing() -> Error {
    Error::new(
        StatusCode::NOT_FOUND,
        "pairing-not-found",
        "this pairing has ended; start again",
    )
}

async fn exchange(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PairingExchange>,
) -> Result<Json<PairingAnswer>> {
    let message = decode(&req.message)?;
    let fingerprint = ca_fingerprint(&state)?;
    let mut pairings = state.pairings.lock().expect("pairing lock");
    prune(&state, &mut pairings);
    let pairing = pairings.get_mut(&id).ok_or_else(no_pairing)?;
    if pairing.exchanged {
        // One guess per code: a second exchange ends the pairing.
        pairings.remove(&id);
        show_on_console(&state, &pairings);
        let _ = state.updates.send(Update::PairingDone(id));
        return Err(no_pairing());
    }
    pairing.exchanged = true;
    let answer =
        pairing::server_answer(PAIRING_CONTEXT, &pairing.code, &id, &fingerprint, &message)
            .map_err(|e| Error::bad_request("bad-request", e.to_string()))?;
    pairing.keys = Some(answer.keys);
    show_on_console(&state, &pairings);
    Ok(Json(PairingAnswer {
        message: BASE64.encode(&answer.message),
        tag: BASE64.encode(&answer.tag),
    }))
}

async fn finish(
    State(state): State<AppState>,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<PairingFinish>,
) -> Result<(StatusCode, Json<PairingResult>)> {
    let tag = decode(&req.tag)?;
    // The pairing ends here whatever happens.
    let pairing = {
        let mut pairings = state.pairings.lock().expect("pairing lock");
        prune(&state, &mut pairings);
        let pairing = pairings.remove(&id).ok_or_else(no_pairing)?;
        show_on_console(&state, &pairings);
        pairing
    };
    let _ = state.updates.send(Update::PairingDone(id.clone()));
    let Some(keys) = pairing.keys else {
        return Err(no_pairing());
    };
    if !keys.verify_device(req.request.as_bytes(), &tag) {
        audit(
            &state,
            Some(pairing.account.clone()),
            "pairing-finish",
            client,
            "code-mismatch",
        )
        .await;
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "code-mismatch",
            "the codes did not match",
        ));
    }
    let pki = state.pki.clone().ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "no-tls",
            "this server is not serving HTTPS",
        )
    })?;
    let device_id = random::token()[..16].to_owned();
    let request = req.request.clone();
    let issued_id = device_id.clone();
    let (certificate, fingerprint) = tokio::task::spawn_blocking(move || {
        pki.issue_device(&request, &issued_id, time::OffsetDateTime::now_utc())
    })
    .await
    .map_err(Error::internal)??;
    let mut features = req.features.clone();
    features.sort();
    features.dedup();
    let peer = features.contains(&DeviceFeature::Peer);
    if peer != pairing.server_link || (peer && features.len() != 1) {
        return Err(Error::forbidden(
            "a linked server has the peer feature alone, and only it",
        ));
    }
    let row = DeviceRow {
        id: device_id.clone(),
        account_id: pairing.account_id,
        account: pairing.account.clone(),
        name: pairing.device_name.clone(),
        features,
        cert_sha256: fingerprint.to_vec(),
        paired_at: state.now(),
        last_seen: 0,
        cleanup_until: 0,
        quota_bytes: 0,
        ai_blocked: false,
    };
    let insert = row.clone();
    state
        .store
        .run(move |conn| store::insert_device(conn, &insert))
        .await?;
    if row.features.contains(&DeviceFeature::Files) {
        crate::accounts::ensure_device_share_password(&state, pairing.account_id).await?;
    }
    audit(
        &state,
        Some(pairing.account.clone()),
        "pairing-finish",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    if pairing.server_link {
        state
            .linked_devices
            .lock()
            .expect("linked devices lock")
            .insert(id.clone(), device_id.clone());
    }
    let info = device_info(&state, &row).await?;
    Ok((
        StatusCode::CREATED,
        Json(PairingResult {
            certificate,
            device_port: state.device_port,
            ca_pem: state
                .pki
                .as_ref()
                .map(|p| p.ca_pem())
                .transpose()?
                .unwrap_or_default(),
            info,
        }),
    ))
}

/// A request from a paired device, identified by its certificate.
pub struct DeviceAuth {
    pub device: DeviceRow,
    pub account: AccountRow,
}

impl DeviceAuth {
    pub fn require(&self, feature: DeviceFeature) -> Result<()> {
        if self.device.features.contains(&feature) {
            Ok(())
        } else {
            Err(Error::forbidden(format!(
                "this device was not paired for {}",
                feature.as_str()
            )))
        }
    }

    /// Only a server that an administrator linked.
    pub fn require_linked_server(&self) -> Result<()> {
        if !self.device.is_linked_server() {
            return Err(Error::forbidden("this is not a linked server"));
        }
        if self.account.role != Role::Admin {
            return Err(Error::forbidden(
                "the account that linked this server is no longer an administrator",
            ));
        }
        Ok(())
    }
}

impl FromRequestParts<AppState> for DeviceAuth {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let Some(PeerCertificate(Some(fingerprint))) =
            parts.extensions.get::<PeerCertificate>().copied()
        else {
            return Err(Error::unauthorized());
        };
        let now = state.now();
        let found = state
            .store
            .run(move |conn| {
                let Some(device) = store::device_by_certificate(conn, &fingerprint)? else {
                    return Ok(None);
                };
                let Some(account) = store::account_by_id(conn, device.account_id)? else {
                    return Ok(None);
                };
                if now - device.last_seen >= 60 {
                    store::touch_device(conn, &device.id, now)?;
                }
                Ok(Some((device, account)))
            })
            .await?;
        match found {
            Some((device, account)) if !account.disabled => Ok(DeviceAuth { device, account }),
            _ => Err(Error::unauthorized()),
        }
    }
}

/// Bytes of backups each device's repository holds.
async fn backup_usage(state: &AppState, rows: &[DeviceRow]) -> HashMap<String, u64> {
    let backups = state.backups.clone();
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    tokio::task::spawn_blocking(move || {
        ids.into_iter()
            .map(|id| (backups.used(&id), id))
            .map(|(b, id)| (id, b))
            .collect()
    })
    .await
    .unwrap_or_default()
}

fn device_view(
    row: &DeviceRow,
    usage: &HashMap<String, u64>,
    now: i64,
    ai: &crate::ai::Ai,
) -> Device {
    Device {
        id: row.id.clone(),
        name: row.name.clone(),
        account: row.account.clone(),
        features: row.features.clone(),
        paired_at: row.paired_at,
        last_seen: row.last_seen,
        backup_bytes: usage.get(&row.id).copied().unwrap_or(0),
        cleanup_until: if row.cleanup_until > now {
            row.cleanup_until
        } else {
            0
        },
        quota_bytes: row.quota_bytes.max(0) as u64,
        ai_requests_today: ai.requests_today(&row.id, now),
    }
}

/// Whether `account` may only read `share`; none when it can't open it.
fn opens_read_only(share: &serde_json::Value, account: &str) -> Option<bool> {
    let access = share["effective"]
        .as_array()?
        .iter()
        .find(|a| a["user"] == account)?;
    match access["level"].as_str()? {
        "read" => Some(true),
        "write" => Some(false),
        _ => None,
    }
}

/// The shares `account` can open, from the root service (Classic shares and
/// published Smart Pool folders).
async fn shares_for(state: &AppState, account: &str) -> Vec<DeviceShare> {
    let mut result = Vec::new();
    if let Ok(storage) = state.system.query("storage").await {
        result.extend(
            storage["shares"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|share| {
                    Some(DeviceShare {
                        name: share["name"].as_str()?.to_owned(),
                        read_only: opens_read_only(share, account)?,
                        display_name: None,
                    })
                }),
        );
    }
    if let Ok(smart) = state.system.query("smart-pool-status").await {
        for pool in smart["pools"].as_array().into_iter().flatten() {
            let Some(folders) = pool["inventory"]["folders"].as_array() else {
                continue;
            };
            for folder in folders {
                if !folder["retainedUntil"].is_null() {
                    continue;
                }
                let Some(name) = folder["share"].as_str() else {
                    continue;
                };
                let Some(display) = folder["name"].as_str() else {
                    continue;
                };
                let has_access = folder["publication"]
                    .as_array()
                    .is_some_and(|users| users.iter().any(|u| u.as_str() == Some(account)))
                    || folder["grants"]
                        .as_array()
                        .is_some_and(|grants| grants.iter().any(|g| g["nameAtGrant"] == account));
                if !has_access {
                    continue;
                }
                let is_editor = folder["editors"]
                    .as_array()
                    .is_some_and(|editors| editors.iter().any(|u| u.as_str() == Some(account)));
                let held = folder["editingHold"]
                    .as_str()
                    .is_some_and(|r| !r.is_empty());
                result.push(DeviceShare {
                    name: name.to_owned(),
                    read_only: !is_editor || held,
                    display_name: Some(display.to_owned()),
                });
            }
        }
    }
    result
}

/// Derives per-share protection, health, snapshot, backup, space, and
/// encryption metadata from the server's real Classic and Smart Pool state.
async fn share_protections_for(state: &AppState, account: &str) -> Vec<ShareProtection> {
    let storage = state.system.query("storage").await.ok();
    let snapshots = state.system.query("snapshots").await.ok();
    let smart = state.system.query("smart-pool-status").await.ok();
    let mut protections = build_share_protections(
        storage.as_ref(),
        snapshots.as_ref(),
        smart.as_ref(),
        account,
    );
    if let Some(cloud) = state.cloud.as_ref() {
        let backups = cloud.backup_index(&state.sealer).await;
        let folders = smart.as_ref().map(smart_folder_ids).unwrap_or_default();
        for item in &mut protections {
            let source_id = if item.pool_kind == SharePoolKind::Smart {
                folders.get(&item.share).map(|id| format!("smart:{id}"))
            } else {
                Some(format!("share:{}", item.share))
            };
            if let Some(source_id) = source_id {
                let (configured, last_at) = backups.status(&source_id);
                item.backup_configured = configured;
                item.last_backup_at = last_at;
            }
        }
    }
    protections
}

/// The Smart Pool folders by their name on the network.
fn smart_folder_ids(smart: &serde_json::Value) -> HashMap<String, String> {
    let pools = smart["pools"].as_array().into_iter().flatten();
    pools
        .flat_map(|pool| [&pool["inventory"]["folders"], &pool["decision"]["folders"]])
        .flat_map(|folders| folders.as_array().into_iter().flatten())
        .filter_map(|f| {
            Some((
                f["share"].as_str()?.to_owned(),
                f["id"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// Pure derivation of share protection metadata from `storage`, `snapshots`,
/// and `smart-pool-status` query payloads.
pub(crate) fn build_share_protections(
    storage: Option<&serde_json::Value>,
    snapshots: Option<&serde_json::Value>,
    smart: Option<&serde_json::Value>,
    account: &str,
) -> Vec<ShareProtection> {
    let mut out = Vec::new();
    let mut snap_counts: HashMap<&str, u32> = HashMap::new();
    if let Some(list) = snapshots.and_then(|v| v.as_array()) {
        for snap in list {
            if let Some(ds) = snap["dataset"].as_str() {
                *snap_counts.entry(ds).or_insert(0) += 1;
            }
        }
    }
    if let Some(storage) = storage {
        let pools = storage["pools"].as_array();
        for share in storage["shares"].as_array().into_iter().flatten() {
            let Some(read_only) = opens_read_only(share, account) else {
                continue;
            };
            let Some(name) = share["name"].as_str() else {
                continue;
            };
            let source = share["source"].as_str().unwrap_or_default();
            let pool_name_candidate = source.split('/').next().unwrap_or_default();
            let pool = pools.and_then(|arr| {
                arr.iter()
                    .find(|p| p["name"].as_str() == Some(pool_name_candidate))
            });
            let (
                pool_name,
                pool_kind,
                level,
                layout,
                failures_tolerated,
                health,
                rebuild_progress,
                free_bytes,
                total_bytes,
                encrypted,
            ) = if let Some(pool) = pool {
                derive_classic_pool(pool)
            } else {
                (
                    None,
                    SharePoolKind::Import,
                    ShareProtectionLevel::Unknown,
                    ShareLayoutKind::Imported,
                    0,
                    ShareHealth::Healthy,
                    None,
                    None,
                    None,
                    false,
                )
            };
            let supports_snaps = matches!(pool_kind, SharePoolKind::Zfs | SharePoolKind::Btrfs);
            let previous_versions =
                supports_snaps && share["previousVersions"].as_bool().unwrap_or(true);
            let snapshot_count = if supports_snaps {
                snap_counts.get(source).copied()
            } else {
                None
            };
            out.push(ShareProtection {
                share: name.to_owned(),
                display_name: name.to_owned(),
                pool_name,
                pool_kind,
                level,
                layout,
                failures_tolerated,
                health,
                rebuild_progress,
                access: if read_only {
                    ShareAccessState::ReadOnly
                } else {
                    ShareAccessState::Editable
                },
                editing_hold: None,
                previous_versions,
                snapshot_count,
                backup_configured: false,
                last_backup_at: None,
                free_bytes,
                total_bytes,
                encrypted,
            });
        }
    }
    if let Some(smart) = smart {
        for pool in smart["pools"].as_array().into_iter().flatten() {
            if let Some(inv) = pool.get("inventory").filter(|v| v.is_object()) {
                let pool_name = inv["name"]
                    .as_str()
                    .or_else(|| pool["pool"].as_str())
                    .map(str::to_owned);
                let encrypted = pool["encryption"].is_object()
                    || inv["members"]
                        .as_array()
                        .is_some_and(|ms| ms.iter().any(|m| !m["luks"].is_null()));
                let Some(folders) = inv["folders"].as_array() else {
                    continue;
                };
                for folder in folders {
                    if !folder["retainedUntil"].is_null() {
                        continue;
                    }
                    let Some(share) = folder["share"].as_str() else {
                        continue;
                    };
                    let Some(display) = folder["name"].as_str() else {
                        continue;
                    };
                    let has_access = folder["publication"]
                        .as_array()
                        .is_some_and(|users| users.iter().any(|u| u.as_str() == Some(account)))
                        || folder["grants"].as_array().is_some_and(|grants| {
                            grants.iter().any(|g| g["nameAtGrant"] == account)
                        });
                    if !has_access {
                        continue;
                    }
                    let area_id = folder["area"].as_str().unwrap_or_default();
                    let (level, layout, failures_tolerated, health, rebuild_progress) =
                        derive_smart_folder(pool, inv, area_id);
                    let has_edit_grant = folder["grants"].as_array().is_some_and(|grants| {
                        grants.iter().any(|g| {
                            g["nameAtGrant"] == account && g["edit"].as_bool() == Some(true)
                        })
                    });
                    let hold = folder["editingHold"]
                        .as_str()
                        .filter(|r| !r.is_empty())
                        .map(str::to_owned);
                    let is_editor = folder["editors"]
                        .as_array()
                        .is_some_and(|editors| editors.iter().any(|u| u.as_str() == Some(account)));
                    let (access, editing_hold) = if has_edit_grant && hold.is_some() {
                        (ShareAccessState::ReadOnlyForNow, hold)
                    } else if is_editor {
                        (ShareAccessState::Editable, None)
                    } else {
                        (ShareAccessState::ReadOnly, None)
                    };
                    let snapshot_count = folder["snapshots"].as_u64().map(|n| n as u32);
                    let previous_versions = folder["previousVersions"].as_bool().unwrap_or(true);
                    let space = inv["spaceByArea"].get(area_id);
                    let free_bytes = space.and_then(|s| s["freeBytes"].as_u64());
                    let total_bytes = space.and_then(|s| s["totalBytes"].as_u64());
                    out.push(ShareProtection {
                        share: share.to_owned(),
                        display_name: display.to_owned(),
                        pool_name: pool_name.clone(),
                        pool_kind: SharePoolKind::Smart,
                        level,
                        layout,
                        failures_tolerated,
                        health,
                        rebuild_progress,
                        access,
                        editing_hold,
                        previous_versions,
                        snapshot_count,
                        backup_configured: false,
                        last_backup_at: None,
                        free_bytes,
                        total_bytes,
                        encrypted,
                    });
                }
            } else if let Some(decision) = pool.get("decision").filter(|v| v.is_object())
                && let Some(folders) = decision["folders"].as_array()
            {
                let pool_name = decision["poolName"]
                    .as_str()
                    .or_else(|| pool["pool"].as_str())
                    .map(str::to_owned);
                let encrypted = decision["encrypted"].as_bool().unwrap_or(false)
                    || pool["encryption"].is_object();
                for folder in folders {
                    let Some(share) = folder["share"].as_str() else {
                        continue;
                    };
                    let Some(display) = folder["name"].as_str() else {
                        continue;
                    };
                    let has_access = folder["grants"]
                        .as_array()
                        .is_some_and(|grants| grants.iter().any(|g| g["nameAtGrant"] == account));
                    if !has_access {
                        continue;
                    }
                    let has_edit_grant = folder["grants"].as_array().is_some_and(|grants| {
                        grants.iter().any(|g| {
                            g["nameAtGrant"] == account && g["edit"].as_bool() == Some(true)
                        })
                    });
                    let layout_tag = folder["layout"].as_str();
                    let preset = folder["preset"].as_str().unwrap_or_default();
                    let legs = folder["legs"].as_u64().unwrap_or(0) as usize;
                    let (layout, level) = match (layout_tag, preset) {
                        (Some("fastMirror"), _) => (
                            ShareLayoutKind::SmartFastMirror,
                            ShareProtectionLevel::Protected,
                        ),
                        (Some("parity"), _) => {
                            let p = folder["parityP"].as_u64().unwrap_or(1);
                            (
                                ShareLayoutKind::SmartParity,
                                if p >= 2 {
                                    ShareProtectionLevel::SuperSafe
                                } else {
                                    ShareProtectionLevel::Protected
                                },
                            )
                        }
                        (_, "superSafe") => (
                            ShareLayoutKind::SmartSuperSafe,
                            ShareProtectionLevel::SuperSafe,
                        ),
                        (_, "safe") => {
                            (ShareLayoutKind::SmartSafe, ShareProtectionLevel::Protected)
                        }
                        (_, "fast") if legs == 1 => (
                            ShareLayoutKind::SmartUnsafe,
                            ShareProtectionLevel::Unprotected,
                        ),
                        (_, "fast") => (
                            ShareLayoutKind::SmartFast,
                            ShareProtectionLevel::Unprotected,
                        ),
                        _ => (ShareLayoutKind::Unknown, ShareProtectionLevel::Unknown),
                    };
                    let affected = folder["affected"].as_bool().unwrap_or(true);
                    let (access, editing_hold) = if has_edit_grant {
                        (
                            ShareAccessState::ReadOnlyForNow,
                            Some("diskMissing".to_owned()),
                        )
                    } else {
                        (ShareAccessState::ReadOnly, None)
                    };
                    out.push(ShareProtection {
                        share: share.to_owned(),
                        display_name: display.to_owned(),
                        pool_name: pool_name.clone(),
                        pool_kind: SharePoolKind::Smart,
                        level,
                        layout,
                        failures_tolerated: 0,
                        health: if affected {
                            ShareHealth::Degraded
                        } else {
                            ShareHealth::Healthy
                        },
                        rebuild_progress: None,
                        access,
                        editing_hold,
                        previous_versions: folder["previousVersions"].as_bool().unwrap_or(true),
                        snapshot_count: folder["snapshots"].as_u64().map(|n| n as u32),
                        backup_configured: false,
                        last_backup_at: None,
                        free_bytes: None,
                        total_bytes: None,
                        encrypted,
                    });
                }
            }
        }
    }
    out
}

#[allow(clippy::type_complexity)]
fn derive_classic_pool(
    pool: &serde_json::Value,
) -> (
    Option<String>,
    SharePoolKind,
    ShareProtectionLevel,
    ShareLayoutKind,
    u8,
    ShareHealth,
    Option<String>,
    Option<u64>,
    Option<u64>,
    bool,
) {
    let pool_name = pool["name"].as_str().map(str::to_owned);
    let kind_str = pool["kind"].as_str().unwrap_or_default();
    let layout_str = pool["layout"].as_str().unwrap_or_default();
    let pool_kind = match kind_str {
        "zfs" => SharePoolKind::Zfs,
        "btrfs" => SharePoolKind::Btrfs,
        "array" => SharePoolKind::Array,
        _ => SharePoolKind::Import,
    };
    let (layout, level, failures_tolerated) = match pool_kind {
        SharePoolKind::Zfs => {
            // Prefer exact vdev kind when present (captures raidz3 and mirror width).
            let data_vdevs: Vec<&serde_json::Value> = pool["vdevs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|v| v["role"].as_str() == Some("data"))
                .collect();
            if !data_vdevs.is_empty() {
                let mut min_tol = u8::MAX;
                let mut worst_layout = ShareLayoutKind::ZfsMirror;
                for v in &data_vdevs {
                    let vk = v["kind"].as_str().unwrap_or_default();
                    let disks = v["disks"].as_array().map_or(0, Vec::len);
                    let (vl, tol) = match vk {
                        "raidz3" => (ShareLayoutKind::ZfsRaidz3, 3u8),
                        "raidz2" => (ShareLayoutKind::ZfsRaidz2, 2u8),
                        "raidz1" => (ShareLayoutKind::ZfsRaidz1, 1u8),
                        "mirror" => (
                            ShareLayoutKind::ZfsMirror,
                            disks.saturating_sub(1).clamp(1, 255) as u8,
                        ),
                        _ => (ShareLayoutKind::ZfsSingle, 0u8),
                    };
                    if tol < min_tol {
                        min_tol = tol;
                        worst_layout = vl;
                    }
                }
                let lvl = match min_tol {
                    0 => ShareProtectionLevel::Unprotected,
                    1 => ShareProtectionLevel::Protected,
                    _ => ShareProtectionLevel::SuperSafe,
                };
                (worst_layout, lvl, min_tol)
            } else {
                match layout_str {
                    "raidz2" => (
                        ShareLayoutKind::ZfsRaidz2,
                        ShareProtectionLevel::SuperSafe,
                        2,
                    ),
                    "raidz1" => (
                        ShareLayoutKind::ZfsRaidz1,
                        ShareProtectionLevel::Protected,
                        1,
                    ),
                    "mirror" => (
                        ShareLayoutKind::ZfsMirror,
                        ShareProtectionLevel::Protected,
                        1,
                    ),
                    _ => (
                        ShareLayoutKind::ZfsSingle,
                        ShareProtectionLevel::Unprotected,
                        0,
                    ),
                }
            }
        }
        SharePoolKind::Btrfs => match layout_str {
            "mirror" => (
                ShareLayoutKind::BtrfsMirror,
                ShareProtectionLevel::Protected,
                1,
            ),
            _ => (
                ShareLayoutKind::BtrfsSingle,
                ShareProtectionLevel::Unprotected,
                0,
            ),
        },
        SharePoolKind::Array => match layout_str {
            // Until the first parity is done, it protects nothing.
            "snapraid" if pool["parity"]["lastSync"].is_i64() => (
                ShareLayoutKind::ArraySnapraid,
                ShareProtectionLevel::Protected,
                1,
            ),
            _ => (
                ShareLayoutKind::ArrayIndependent,
                ShareProtectionLevel::Unprotected,
                0,
            ),
        },
        _ => (ShareLayoutKind::Imported, ShareProtectionLevel::Unknown, 0),
    };
    let activity = pool["activity"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let rebuilding = activity.as_deref().is_some_and(|a| {
        let low = a.to_ascii_lowercase();
        low.contains("resilver") || low.contains("rebuild") || low.contains("expand")
    });
    let health_str = pool["health"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let health = if rebuilding {
        ShareHealth::Rebuilding
    } else if pool["locked"].as_bool() == Some(true)
        || matches!(
            health_str.as_str(),
            "faulted" | "offline" | "unavail" | "unavailable" | "suspended"
        )
    {
        ShareHealth::Offline
    } else if health_str == "degraded"
        || pool["replaceable"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    {
        ShareHealth::Degraded
    } else {
        ShareHealth::Healthy
    };
    let (free_bytes, total_bytes) = if health == ShareHealth::Offline {
        (None, None)
    } else {
        let total = pool["sizeBytes"].as_u64().filter(|&t| t > 0);
        let used = pool["usedBytes"].as_u64();
        let free = match (total, used) {
            (Some(t), Some(u)) => Some(t.saturating_sub(u)),
            _ => None,
        };
        (free, total)
    };
    let encrypted = pool["encrypted"].as_bool().unwrap_or(false)
        || pool["parity"]["encrypted"].as_bool().unwrap_or(false);
    (
        pool_name,
        pool_kind,
        level,
        layout,
        failures_tolerated,
        health,
        if rebuilding { activity } else { None },
        free_bytes,
        total_bytes,
        encrypted,
    )
}

fn derive_smart_folder(
    pool: &serde_json::Value,
    inv: &serde_json::Value,
    area_id: &str,
) -> (
    ShareProtectionLevel,
    ShareLayoutKind,
    u8,
    ShareHealth,
    Option<String>,
) {
    // 1. FastMirror home
    if let Some(fm) = inv["fastMirrorStatus"]
        .as_array()
        .and_then(|arr| arr.iter().find(|m| m["fsUuid"].as_str() == Some(area_id)))
    {
        let tol = fm["failuresTolerated"].as_u64().unwrap_or(1) as u8;
        let rebuilding = fm["rebuilding"].as_bool().unwrap_or(false);
        let progress = fm["rebuildProgress"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let health = if fm["mounted"].as_bool() == Some(false) {
            ShareHealth::Offline
        } else if rebuilding {
            ShareHealth::Rebuilding
        } else if fm["degraded"].as_bool().unwrap_or(false) {
            ShareHealth::Degraded
        } else {
            ShareHealth::Healthy
        };
        let level = if tol >= 2 {
            ShareProtectionLevel::SuperSafe
        } else {
            ShareProtectionLevel::Protected
        };
        return (
            level,
            ShareLayoutKind::SmartFastMirror,
            tol,
            health,
            progress,
        );
    }
    // 2. Distributed parity set (Safe / SuperSafe parity)
    if let Some(ps) = inv["paritySets"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["fs_uuid"].as_str() == Some(area_id)))
    {
        let home_id = ps["home_id"].as_str().unwrap_or_default();
        let status = inv["paritySetStatus"]
            .as_array()
            .and_then(|arr| arr.iter().find(|s| s["homeId"].as_str() == Some(home_id)));
        let p = ps["policy"]["recipe"]["p"].as_u64().unwrap_or(1) as u8;
        let level = if p >= 2 {
            ShareProtectionLevel::SuperSafe
        } else {
            ShareProtectionLevel::Protected
        };
        let expanding = inv["activeExpandJob"]["homeId"].as_str() == Some(home_id);
        let rebuilding = expanding
            || status
                .and_then(|s| s["rebuilding"].as_bool())
                .unwrap_or(false);
        let progress = status
            .and_then(|s| s["rebuildProgress"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                expanding.then(|| {
                    inv["activeExpandJob"]["percent"]
                        .as_u64()
                        .map(|pct| format!("{pct}%"))
                        .unwrap_or_default()
                })
            })
            .filter(|s| !s.is_empty());
        let mounted = status.and_then(|s| s["mounted"].as_bool()).unwrap_or(true);
        let ps_state = ps["state"].as_str().unwrap_or("ready");
        let present_members: std::collections::HashSet<&str> = inv["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["records_guid"].as_str())
            .collect();
        let member_missing = !present_members.is_empty()
            && ps["extra_tiers"]
                .as_array()
                .into_iter()
                .flatten()
                .chain([ps])
                .flat_map(|group| group["members"].as_array().into_iter().flatten())
                .filter_map(|pm| pm["member_guid"].as_str())
                .any(|guid| !present_members.contains(guid));
        let health = if !mounted {
            ShareHealth::Offline
        } else if rebuilding {
            ShareHealth::Rebuilding
        } else if ps_state != "ready"
            || member_missing
            || status
                .and_then(|s| s["degraded"].as_bool())
                .unwrap_or(false)
            || status
                .and_then(|s| s["unresolvedScrub"].as_bool())
                .unwrap_or(false)
        {
            ShareHealth::Degraded
        } else {
            ShareHealth::Healthy
        };
        return (level, ShareLayoutKind::SmartParity, p, health, progress);
    }
    // 3. Standard Smart Pool area (Safe, SuperSafe, Fast, Unsafe)
    let area = inv["areas"]
        .as_array()
        .and_then(|arr| arr.iter().find(|a| a["id"].as_str() == Some(area_id)));
    let binding = inv["bindings"]
        .as_array()
        .and_then(|arr| arr.iter().find(|b| b["fs_uuid"].as_str() == Some(area_id)));
    let legs = binding
        .and_then(|b| b["legs"].as_array())
        .map_or(0, Vec::len);
    let preset = area
        .and_then(|a| a["preset"].as_str())
        .or_else(|| binding.and_then(|b| b["preset"].as_str()))
        .unwrap_or_default();
    let redundancy = area.and_then(|a| a["redundancy"].as_u64()).map(|r| r as u8);
    let (layout, level, default_tol) = match preset {
        "superSafe" => (
            ShareLayoutKind::SmartSuperSafe,
            ShareProtectionLevel::SuperSafe,
            2,
        ),
        "safe" => (
            ShareLayoutKind::SmartSafe,
            ShareProtectionLevel::Protected,
            1,
        ),
        "fast" if legs == 1 => (
            ShareLayoutKind::SmartUnsafe,
            ShareProtectionLevel::Unprotected,
            0,
        ),
        "fast" => (
            ShareLayoutKind::SmartFast,
            ShareProtectionLevel::Unprotected,
            0,
        ),
        _ => (ShareLayoutKind::Unknown, ShareProtectionLevel::Unknown, 0),
    };
    let readable = area.and_then(|a| a["readable"].as_bool()).unwrap_or(false);
    let pool_health = inv["health"].as_str().unwrap_or("ok");
    // Folders with all their disks are not affected by a missing one.
    let affected = inv["degradedHomes"]
        .as_array()
        .is_none_or(|homes| homes.iter().any(|h| h == area_id));
    let health = if !readable || pool_health == "offline" {
        ShareHealth::Offline
    } else if matches!(pool_health, "frozen" | "quarantined" | "needsDecision")
        || affected
            && (matches!(pool_health, "degraded" | "partlyLost") || pool["repair"].is_object())
    {
        ShareHealth::Degraded
    } else {
        ShareHealth::Healthy
    };
    let failures_tolerated = match (layout, redundancy) {
        (ShareLayoutKind::SmartFast | ShareLayoutKind::SmartUnsafe, _) => 0,
        (_, Some(r)) => r,
        (_, None) => default_tol,
    };
    (level, layout, failures_tolerated, health, None)
}

async fn device_shares(
    State(state): State<AppState>,
    auth: DeviceAuth,
) -> Result<Json<DeviceSharesResponse>> {
    auth.require(DeviceFeature::Files)?;
    let shares = share_protections_for(&state, &auth.account.name).await;
    Ok(Json(DeviceSharesResponse { shares }))
}

pub async fn device_info(state: &AppState, row: &DeviceRow) -> Result<DeviceInfo> {
    let account_id = row.account_id;
    let account = state
        .store
        .run(move |conn| store::account_by_id(conn, account_id))
        .await?
        .ok_or_else(Error::unauthorized)?;
    let files = row.features.contains(&DeviceFeature::Files);
    let credentials = DeviceCredentials {
        share_user: account.name.clone(),
        share_password: if files {
            account
                .share_password_sealed
                .as_deref()
                .and_then(|sealed| state.sealer.open_sealed(sealed))
                .and_then(|plain| String::from_utf8(plain).ok())
        } else {
            None
        },
        shares: if files {
            shares_for(state, &account.name).await
        } else {
            Vec::new()
        },
    };
    let ai_models = if row.features.contains(&DeviceFeature::Ai) {
        crate::ai::models(state).await
    } else {
        Vec::new()
    };
    let usage = backup_usage(state, std::slice::from_ref(row)).await;
    let backups_ready = state.backups.ready_root().is_some();
    let backups = if row.features.contains(&DeviceFeature::Backups) && backups_ready {
        let account_id = row.account_id;
        let repos = state
            .store
            .run(move |conn| store::repositories(conn, account_id))
            .await?;
        let store_backups = state.backups.clone();
        let own = row.id.clone();
        tokio::task::spawn_blocking(move || {
            repos
                .into_iter()
                .map(|r| BackupRepository {
                    own: r.id == own,
                    used_bytes: store_backups.used(&r.id),
                    id: r.id,
                    device_name: r.device_name,
                })
                .collect()
        })
        .await
        .map_err(Error::internal)?
    } else {
        Vec::new()
    };
    Ok(DeviceInfo {
        device: device_view(row, &usage, state.now(), &state.ai),
        server: state.name(),
        role: account.role,
        credentials,
        ai_models,
        backups,
        backups_ready,
        vpn: crate::vpn::running(state).await,
        link_version: LINK_VERSION,
    })
}

async fn info(
    State(state): State<AppState>,
    auth: DeviceAuth,
    _: SupportedClient,
) -> Result<Json<DeviceInfo>> {
    Ok(Json(device_info(&state, &auth.device).await?))
}

#[derive(serde::Deserialize)]
struct FeaturesRequest {
    #[serde(deserialize_with = "enzimos_server_protocol::known_entries")]
    features: Vec<DeviceFeature>,
}

/// The person turned features on or off in the desktop's settings.
async fn set_features(
    State(state): State<AppState>,
    Client(client): Client,
    auth: DeviceAuth,
    Json(req): Json<FeaturesRequest>,
) -> Result<Json<DeviceInfo>> {
    let mut features = req.features;
    features.sort();
    features.dedup();
    if features.contains(&DeviceFeature::Peer) {
        return Err(Error::forbidden(
            "a paired computer cannot become a linked server",
        ));
    }
    let id = auth.device.id.clone();
    let stored = features.clone();
    state
        .store
        .run(move |conn| {
            // Read again: an administrator may have changed it meanwhile.
            let device = store::device(conn, &id)?.ok_or_else(Error::unauthorized)?;
            if device.features.contains(&DeviceFeature::Peer) {
                return Err(Error::forbidden(
                    "a linked server cannot change its features",
                ));
            }
            if device.ai_blocked && stored.contains(&DeviceFeature::Ai) {
                return Err(Error::forbidden(
                    "an administrator turned off Local AI for this computer",
                ));
            }
            store::set_device_features(conn, &id, &stored)
        })
        .await?;
    if features.contains(&DeviceFeature::Files) {
        crate::accounts::ensure_device_share_password(&state, auth.device.account_id).await?;
    }
    audit(
        &state,
        Some(auth.account.name.clone()),
        "device-features",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    let mut row = auth.device;
    row.features = features;
    Ok(Json(device_info(&state, &row).await?))
}

/// Unpairs every computer of an account, and stops pairings it has started.
/// Linked servers stay: they belong to the server, not to the account.
pub(crate) async fn forget_account_devices(
    state: &AppState,
    account_id: i64,
    actor: &str,
    client: &str,
) -> Result<()> {
    state
        .pairings
        .lock()
        .expect("pairing lock")
        .retain(|_, p| p.account_id != account_id || p.server_link);
    let mut outcome = Ok(());
    for device in account_devices(state, account_id).await? {
        let forgotten = forget(state, &device, Some(actor.to_owned()), client.to_owned()).await;
        outcome = outcome.and(forgotten);
    }
    outcome
}

pub(crate) async fn account_devices(state: &AppState, account_id: i64) -> Result<Vec<DeviceRow>> {
    let mut rows = state
        .store
        .run(move |conn| store::devices(conn, Some(account_id)))
        .await?;
    rows.retain(|d| !d.features.contains(&DeviceFeature::Peer));
    Ok(rows)
}

async fn unpair_self(
    State(state): State<AppState>,
    Client(client): Client,
    auth: DeviceAuth,
) -> Result<StatusCode> {
    forget(
        &state,
        &auth.device,
        Some(auth.account.name.clone()),
        client,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes a device. If it could open shares, the account's share password
/// changes and its other devices receive the new one.
async fn forget(
    state: &AppState,
    device: &DeviceRow,
    actor: Option<String>,
    client: String,
) -> Result<()> {
    if device.features.contains(&DeviceFeature::Peer) {
        crate::replication::fence(state, &device.id).await?;
    }
    // Its VPN peer goes with it.
    state
        .system
        .call(crate::system::Call::VpnForgetDevice {
            device: device.id.clone(),
        })
        .await?;
    let id = device.id.clone();
    state
        .store
        .run(move |conn| store::delete_device(conn, &id))
        .await?;
    let _ = state.updates.send(Update::DeviceRemoved(device.id.clone()));
    let _ = state.updates.send(Update::Devices);
    if device.features.contains(&DeviceFeature::Files) {
        crate::accounts::rotate_share_password(state, device.account_id).await?;
    }
    audit(state, actor, "device-remove", client, "ok").await;
    Ok(())
}

async fn list(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<DeviceList>> {
    let admin = signed_in.account.role == Role::Admin;
    let only = (!admin).then_some(signed_in.account.id);
    let rows = state
        .store
        .run(move |conn| store::devices(conn, only))
        .await?;
    let usage = backup_usage(&state, &rows).await;
    let now = state.now();
    let pending = {
        let mut pairings = state.pairings.lock().expect("pairing lock");
        prune(&state, &mut pairings);
        pairings
            .iter()
            .filter(|(_, p)| {
                !p.exchanged && !p.internal && (admin || p.account_id == signed_in.account.id)
            })
            .map(|(id, p)| pending_view(id, p))
            .collect()
    };
    Ok(Json(DeviceList {
        devices: rows
            .iter()
            // Linked servers are listed with the servers, not as devices.
            .filter(|r| !r.features.contains(&DeviceFeature::Peer))
            .map(|r| device_view(r, &usage, now, &state.ai))
            .collect(),
        pending,
        backups_ready: state.backups.ready_root().is_some(),
    }))
}

async fn device_for(state: &AppState, signed_in: &SignedIn, id: String) -> Result<DeviceRow> {
    let row = state
        .store
        .run(move |conn| store::device(conn, &id))
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not-found", "no such device"))?;
    if signed_in.account.role != Role::Admin && row.account_id != signed_in.account.id {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such device",
        ));
    }
    Ok(row)
}

async fn remove(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let row = device_for(&state, &signed_in, id).await?;
    forget(&state, &row, Some(signed_in.account.name.clone()), client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Lets a device delete old backups for an hour. Only administrators can:
/// a device's own credentials never can, so a compromised computer cannot
/// erase its history.
async fn allow_cleanup(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<Json<Device>> {
    if signed_in.account.role != Role::Admin {
        return Err(Error::forbidden(
            "only administrators can allow backup cleanup",
        ));
    }
    let row = device_for(&state, &signed_in, id.clone()).await?;
    let until = state.now() + CLEANUP_SECONDS;
    state
        .store
        .run(move |conn| store::set_device_cleanup(conn, &id, until))
        .await?;
    audit(
        &state,
        Some(signed_in.account.name.clone()),
        "backup-cleanup-allow",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    let mut view = device_view(
        &row,
        &backup_usage(&state, std::slice::from_ref(&row)).await,
        state.now(),
        &state.ai,
    );
    view.cleanup_until = until;
    Ok(Json(view))
}

/// Ends a cleanup window early.
async fn stop_cleanup(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    if signed_in.account.role != Role::Admin {
        return Err(Error::forbidden(
            "only administrators can change backup cleanup",
        ));
    }
    device_for(&state, &signed_in, id.clone()).await?;
    state
        .store
        .run(move |conn| store::set_device_cleanup(conn, &id, 0))
        .await?;
    audit(
        &state,
        Some(signed_in.account.name.clone()),
        "backup-cleanup-stop",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    Ok(StatusCode::NO_CONTENT)
}

/// Ends a pairing that is waiting for its code: the account that started it
/// or an administrator can, when they did not expect it.
async fn cancel(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let admin = signed_in.account.role == Role::Admin;
    {
        let mut pairings = state.pairings.lock().expect("pairing lock");
        match pairings.get(&id) {
            Some(p) if admin || p.account_id == signed_in.account.id => {
                pairings.remove(&id);
                show_on_console(&state, &pairings);
            }
            _ => return Err(no_pairing()),
        }
    }
    let _ = state.updates.send(Update::PairingDone(id));
    audit(
        &state,
        Some(signed_in.account.name.clone()),
        "pairing-cancel",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_quota(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<DeviceQuota>,
) -> Result<Json<Device>> {
    if signed_in.account.role != Role::Admin {
        return Err(Error::forbidden(
            "only administrators can change backup space",
        ));
    }
    let mut row = device_for(&state, &signed_in, id.clone()).await?;
    let bytes = i64::try_from(req.quota_bytes)
        .map_err(|_| Error::bad_request("bad-request", "too large"))?;
    state
        .store
        .run(move |conn| store::set_device_quota(conn, &id, bytes))
        .await?;
    row.quota_bytes = bytes;
    audit(
        &state,
        Some(signed_in.account.name.clone()),
        "backup-quota-set",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    Ok(Json(device_view(
        &row,
        &backup_usage(&state, std::slice::from_ref(&row)).await,
        state.now(),
        &state.ai,
    )))
}

async fn device_owner_role(state: &AppState, account_id: i64) -> Option<Role> {
    state
        .store
        .run(move |conn| {
            use rusqlite::OptionalExtension;
            let row: Option<(String, bool)> = conn
                .query_row(
                    "SELECT role, disabled FROM accounts WHERE id = ?1",
                    [account_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            Ok(row.and_then(|(role, disabled)| {
                if disabled {
                    None
                } else if role == "admin" {
                    Some(Role::Admin)
                } else {
                    Some(Role::Member)
                }
            }))
        })
        .await
        .ok()
        .flatten()
}

/// `GET /api/v1/device/events`: server notifications for administrators'
/// devices, changes to this device's own credentials, and a shutdown on UPS
/// battery for devices on the same UPS. The stream ends
/// when the device is removed.
async fn device_events(
    State(state): State<AppState>,
    auth: DeviceAuth,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let mut admin = auth.account.role == Role::Admin;
    let account_id = auth.account.id;
    let notifications = auth.device.features.contains(&DeviceFeature::Notifications);
    let account = auth.account.name.clone();
    let device = auth.device.id.clone();
    let mut live = state.updates.subscribe();
    state
        .device_listeners
        .lock()
        .expect("device streams")
        .push(device.clone());
    let (tx, rx) = tokio::sync::mpsc::channel(32);

    tokio::spawn(async move {
        loop {
            let update = tokio::select! {
                _ = tx.closed() => break,
                update = live.recv() => update,
            };
            match update {
                Ok(Update::DeviceRemoved(id)) if id == device => break,
                Ok(Update::SessionEnded) => match device_owner_role(&state, account_id).await {
                    Some(role) => admin = role == Role::Admin,
                    None => break,
                },
                Ok(update) => {
                    let event = match update {
                        Update::Notification(n) if admin && notifications => {
                            Event::default().event("notification").json_data(n)
                        }
                        Update::Renamed(r) => Event::default().event("renamed").json_data(r),
                        // Only computers the owner put on the same UPS shut down.
                        Update::Power(p)
                            if p["devices"]
                                .as_array()
                                .is_some_and(|d| d.iter().any(|d| *d == *device)) =>
                        {
                            Event::default().event("power").json_data(
                                serde_json::json!({ "reason": p["reason"], "inSeconds": p["inSeconds"], "cancel": p["cancel"] == true }),
                            )
                        }
                        Update::Credentials(name) if name == account => {
                            Ok(Event::default().event("credentials").data("changed"))
                        }
                        _ => continue,
                    };
                    if let Ok(event) = event
                        && tx.send(Ok(event)).await.is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    match device_owner_role(&state, account_id).await {
                        Some(role) => admin = role == Role::Admin,
                        None => break,
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
        let mut listeners = state.device_listeners.lock().expect("device streams");
        if let Some(i) = listeners.iter().position(|id| id == &device) {
            listeners.swap_remove(i);
        }
    });

    Sse::new(tokio_stream::wrappers::ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn clients_without_a_version_are_the_first_and_older_ones_are_refused() {
        let mut headers = HeaderMap::new();
        assert!(supported(&headers).is_ok());
        headers.insert(LINK_VERSION_HEADER, (OLDEST_CLIENT - 1).into());
        assert!(supported(&headers).is_err());
    }
}

#[cfg(test)]
mod share_protection_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn derives_classic_zfs_and_smart_pool_protections() {
        let storage = json!({
            "pools": [
                {
                    "name": "tank",
                    "kind": "zfs",
                    "layout": "mirror",
                    "health": "ONLINE",
                    "sizeBytes": 1_000_000_000u64,
                    "usedBytes": 250_000_000u64,
                    "encrypted": true,
                    "vdevs": [
                        {"role": "data", "kind": "mirror", "name": "mirror-0", "disks": ["a", "b"]}
                    ]
                },
                {
                    "name": "archive",
                    "kind": "zfs",
                    "layout": "raidz2",
                    "health": "DEGRADED",
                    "sizeBytes": 4_000_000_000u64,
                    "usedBytes": 1_000_000_000u64,
                    "activity": "resilver in progress 42%",
                    "vdevs": [
                        {"role": "data", "kind": "raidz2", "name": "raidz2-0", "disks": ["c", "d", "e", "f"]}
                    ]
                }
            ],
            "shares": [
                {
                    "name": "family",
                    "source": "tank/family",
                    "readOnly": false,
                    "previousVersions": true,
                    "effective": [{"user": "alice", "level": "write"}]
                },
                {
                    "name": "vault",
                    "source": "archive/vault",
                    "readOnly": true,
                    "previousVersions": false,
                    "effective": [{"user": "alice", "level": "read"}]
                },
                {
                    "name": "private",
                    "source": "tank/private",
                    "readOnly": false,
                    "effective": [{"user": "alice", "level": "none"}, {"user": "bob", "level": "write"}]
                }
            ]
        });
        let snapshots = json!([
            {"dataset": "tank/family", "name": "hourly-1", "createdAt": 100, "automatic": true},
            {"dataset": "tank/family", "name": "hourly-2", "createdAt": 200, "automatic": true}
        ]);
        let smart = json!({
            "pools": [
                {
                    "pool": "sp1",
                    "encryption": {"generation": 1, "tpmAutoUnlock": true, "locked": false, "rotation": "idle"},
                    "inventory": {
                        "name": "HomePool",
                        "health": "degraded",
                        "parityHealth": "ok",
                        "spaceByArea": {
                            "area-safe": {"totalBytes": 2_000_000_000u64, "freeBytes": 1_200_000_000u64},
                            "area-fast": {"totalBytes": 500_000_000u64, "freeBytes": 400_000_000u64},
                            "area-fm": {"totalBytes": 800_000_000u64, "freeBytes": 600_000_000u64}
                        },
                        "areas": [
                            {"id": "area-safe", "preset": "safe", "readable": true, "writable": false, "redundancy": 1, "salvage": "known"},
                            {"id": "area-fast", "preset": "fast", "readable": true, "writable": true, "redundancy": 0, "salvage": "known"}
                        ],
                        "bindings": [
                            {"fs_uuid": "area-safe", "legs": ["d1", "d2"], "preset": "safe"},
                            {"fs_uuid": "area-fast", "legs": ["d3", "d4"], "preset": "fast"}
                        ],
                        "fastMirrorStatus": [
                            {
                                "homeId": "fm1",
                                "fsUuid": "area-fm",
                                "mounted": true,
                                "writable": true,
                                "degraded": false,
                                "rebuilding": false,
                                "failuresTolerated": 1
                            }
                        ],
                        "folders": [
                            {
                                "id": "f-safe",
                                "share": "photos",
                                "name": "Photos",
                                "area": "area-safe",
                                "retainedUntil": null,
                                "snapshots": 4,
                                "previousVersions": true,
                                "publication": ["alice"],
                                "editors": [],
                                "grants": [
                                    {"accountUid": "u1", "installationId": "i1", "nameAtGrant": "alice", "edit": true, "epoch": 1}
                                ],
                                "editingHold": "diskMissing"
                            },
                            {
                                "id": "f-fast",
                                "share": "scratch",
                                "name": "Scratch",
                                "area": "area-fast",
                                "retainedUntil": null,
                                "snapshots": 0,
                                "previousVersions": false,
                                "publication": ["alice"],
                                "editors": ["alice"],
                                "editingHold": null
                            },
                            {
                                "id": "f-fm",
                                "share": "media",
                                "name": "Media",
                                "area": "area-fm",
                                "retainedUntil": null,
                                "snapshots": 2,
                                "previousVersions": true,
                                "publication": ["alice"],
                                "editors": ["alice"],
                                "editingHold": null
                            }
                        ]
                    }
                }
            ]
        });

        let list = build_share_protections(Some(&storage), Some(&snapshots), Some(&smart), "alice");
        assert_eq!(list.len(), 5, "bob's private share must be excluded");

        let family = list.iter().find(|s| s.share == "family").unwrap();
        assert_eq!(family.pool_kind, SharePoolKind::Zfs);
        assert_eq!(family.layout, ShareLayoutKind::ZfsMirror);
        assert_eq!(family.level, ShareProtectionLevel::Protected);
        assert_eq!(family.failures_tolerated, 1);
        assert_eq!(family.health, ShareHealth::Healthy);
        assert_eq!(family.access, ShareAccessState::Editable);
        assert!(family.previous_versions);
        assert_eq!(family.snapshot_count, Some(2));
        assert_eq!(family.free_bytes, Some(750_000_000));
        assert!(family.encrypted);

        let vault = list.iter().find(|s| s.share == "vault").unwrap();
        assert_eq!(vault.layout, ShareLayoutKind::ZfsRaidz2);
        assert_eq!(vault.level, ShareProtectionLevel::SuperSafe);
        assert_eq!(vault.failures_tolerated, 2);
        assert_eq!(vault.health, ShareHealth::Rebuilding);
        assert_eq!(
            vault.rebuild_progress.as_deref(),
            Some("resilver in progress 42%")
        );
        assert_eq!(vault.access, ShareAccessState::ReadOnly);
        assert!(!vault.previous_versions);

        let photos = list.iter().find(|s| s.share == "photos").unwrap();
        assert_eq!(photos.display_name, "Photos");
        assert_eq!(photos.pool_kind, SharePoolKind::Smart);
        assert_eq!(photos.layout, ShareLayoutKind::SmartSafe);
        assert_eq!(photos.level, ShareProtectionLevel::Protected);
        assert_eq!(photos.health, ShareHealth::Degraded);
        assert_eq!(photos.access, ShareAccessState::ReadOnlyForNow);
        assert_eq!(photos.editing_hold.as_deref(), Some("diskMissing"));
        assert!(photos.previous_versions);
        assert_eq!(photos.snapshot_count, Some(4));
        assert_eq!(photos.free_bytes, Some(1_200_000_000));
        assert!(photos.encrypted);

        let scratch = list.iter().find(|s| s.share == "scratch").unwrap();
        assert_eq!(scratch.layout, ShareLayoutKind::SmartFast);
        assert_eq!(scratch.level, ShareProtectionLevel::Unprotected);
        assert_eq!(scratch.failures_tolerated, 0);
        assert_eq!(scratch.access, ShareAccessState::Editable);
        assert!(!scratch.previous_versions);

        let media = list.iter().find(|s| s.share == "media").unwrap();
        assert_eq!(media.layout, ShareLayoutKind::SmartFastMirror);
        assert_eq!(media.level, ShareProtectionLevel::Protected);
        assert_eq!(media.health, ShareHealth::Healthy);
    }

    #[test]
    fn covers_btrfs_array_import_unavailable_decision_and_readonly_hold_scoping() {
        let storage = json!({
            "pools": [
                {"name": "b1", "kind": "btrfs", "layout": "mirror", "health": "online", "sizeBytes": 1000u64, "usedBytes": 200u64},
                {"name": "b2", "kind": "btrfs", "layout": "single", "health": "unavailable", "sizeBytes": 0u64, "usedBytes": 0u64},
                {"name": "a1", "kind": "array", "layout": "snapraid", "health": "online", "sizeBytes": 5000u64, "usedBytes": 1000u64, "parity": {"mode": "snapraid", "lastSync": 1, "encrypted": true}},
                {"name": "a2", "kind": "array", "layout": "independent", "health": "online", "sizeBytes": 2000u64, "usedBytes": 500u64}
            ],
            "shares": [
                {"name": "s-btrfs-m", "source": "b1/data", "readOnly": false, "effective": [{"user": "alice", "level": "write"}]},
                {"name": "s-btrfs-s", "source": "b2/data", "readOnly": false, "effective": [{"user": "alice", "level": "write"}]},
                {"name": "s-snap", "source": "a1/data", "readOnly": false, "effective": [{"user": "alice", "level": "write"}]},
                {"name": "s-ind", "source": "a2/data", "readOnly": false, "effective": [{"user": "alice", "level": "write"}]},
                {"name": "s-imp", "source": "import:old", "readOnly": true, "effective": [{"user": "alice", "level": "read"}]}
            ]
        });
        let smart = json!({
            "pools": [
                {
                    "pool": "sp-dec",
                    "recordState": "needsDecision",
                    "encryption": {"generation": 1, "locked": false},
                    "decision": {
                        "poolName": "DecPool",
                        "encrypted": true,
                        "folders": [
                            {
                                "id": "f-parity",
                                "share": "archive",
                                "name": "Archive",
                                "area": "ps-1",
                                "layout": "parity",
                                "parityP": 2,
                                "affected": true,
                                "snapshots": 3,
                                "previousVersions": true,
                                "grants": [
                                    {"accountUid": "u1", "installationId": "i1", "nameAtGrant": "alice", "edit": true, "epoch": 1},
                                    {"accountUid": "u2", "installationId": "i1", "nameAtGrant": "bob", "edit": false, "epoch": 1}
                                ]
                            },
                            {
                                "id": "f-fm",
                                "share": "fastdata",
                                "name": "FastData",
                                "area": "fm-1",
                                "layout": "fastMirror",
                                "affected": false,
                                "snapshots": 0,
                                "previousVersions": false,
                                "grants": [
                                    {"accountUid": "u1", "installationId": "i1", "nameAtGrant": "alice", "edit": false, "epoch": 1}
                                ]
                            }
                        ]
                    }
                },
                {
                    "pool": "sp-par",
                    "inventory": {
                        "name": "ParPool",
                        "health": "ok",
                        "parityHealth": "degraded",
                        "members": [{"records_guid": "m1"}, {"records_guid": "m2"}, {"records_guid": "m3"}],
                        "paritySets": [
                            {"home_id": "h1", "fs_uuid": "ps-ok", "state": "ready", "policy": {"recipe": {"kind": "parity", "p": 1}}, "members": [{"member_guid": "m1"}, {"member_guid": "m2"}]},
                            {"home_id": "h2", "fs_uuid": "ps-deg", "state": "ready", "policy": {"recipe": {"kind": "parity", "p": 1}}, "members": [{"member_guid": "m1"}, {"member_guid": "m-missing"}]}
                        ],
                        "paritySetStatus": [
                            {"homeId": "h1", "mounted": true, "degraded": false, "rebuilding": false, "unresolvedScrub": false},
                            {"homeId": "h2", "mounted": true, "degraded": true, "rebuilding": false, "unresolvedScrub": false}
                        ],
                        "folders": [
                            {"id": "fp1", "share": "parok", "name": "ParOk", "area": "ps-ok", "retainedUntil": null, "snapshots": 0, "publication": ["alice"], "editors": ["alice"], "grants": [{"accountUid": "u1", "installationId": "i1", "nameAtGrant": "alice", "edit": true, "epoch": 1}]},
                            {"id": "fp2", "share": "pardeg", "name": "ParDeg", "area": "ps-deg", "retainedUntil": null, "snapshots": 0, "publication": ["alice"], "editors": [], "grants": [{"accountUid": "u1", "installationId": "i1", "nameAtGrant": "alice", "edit": false, "epoch": 1}], "editingHold": "diskMissing"}
                        ]
                    }
                }
            ]
        });

        let alice = build_share_protections(Some(&storage), None, Some(&smart), "alice");
        let btrfs_m = alice.iter().find(|s| s.share == "s-btrfs-m").unwrap();
        assert_eq!(btrfs_m.pool_kind, SharePoolKind::Btrfs);
        assert_eq!(btrfs_m.layout, ShareLayoutKind::BtrfsMirror);
        assert_eq!(btrfs_m.free_bytes, Some(800));

        let btrfs_unavail = alice.iter().find(|s| s.share == "s-btrfs-s").unwrap();
        assert_eq!(btrfs_unavail.health, ShareHealth::Offline);
        assert_eq!(btrfs_unavail.free_bytes, None);
        assert_eq!(btrfs_unavail.total_bytes, None);

        let snap = alice.iter().find(|s| s.share == "s-snap").unwrap();
        assert_eq!(snap.pool_kind, SharePoolKind::Array);
        assert_eq!(snap.layout, ShareLayoutKind::ArraySnapraid);
        assert!(snap.encrypted);

        let ind = alice.iter().find(|s| s.share == "s-ind").unwrap();
        assert_eq!(ind.layout, ShareLayoutKind::ArrayIndependent);
        assert_eq!(ind.level, ShareProtectionLevel::Unprotected);

        let imp = alice.iter().find(|s| s.share == "s-imp").unwrap();
        assert_eq!(imp.pool_kind, SharePoolKind::Import);
        assert_eq!(imp.layout, ShareLayoutKind::Imported);

        let dec_parity = alice.iter().find(|s| s.share == "archive").unwrap();
        assert_eq!(dec_parity.layout, ShareLayoutKind::SmartParity);
        assert_eq!(dec_parity.level, ShareProtectionLevel::SuperSafe);
        assert_eq!(dec_parity.health, ShareHealth::Degraded);
        assert_eq!(dec_parity.access, ShareAccessState::ReadOnlyForNow);
        assert_eq!(dec_parity.editing_hold.as_deref(), Some("diskMissing"));
        assert!(dec_parity.encrypted);

        // Read-only user on the same decision folder gets plain ReadOnly, never ReadOnlyForNow.
        let bob = build_share_protections(Some(&storage), None, Some(&smart), "bob");
        let bob_parity = bob.iter().find(|s| s.share == "archive").unwrap();
        assert_eq!(bob_parity.access, ShareAccessState::ReadOnly);
        assert_eq!(bob_parity.editing_hold, None);

        let dec_fm = alice.iter().find(|s| s.share == "fastdata").unwrap();
        assert_eq!(dec_fm.layout, ShareLayoutKind::SmartFastMirror);
        assert_eq!(dec_fm.health, ShareHealth::Healthy);
        assert_eq!(dec_fm.access, ShareAccessState::ReadOnly);
        assert_eq!(dec_fm.editing_hold, None);

        // Per-parity-set health isolation: ParOk stays Healthy despite pool-wide parityHealth=degraded.
        let par_ok = alice.iter().find(|s| s.share == "parok").unwrap();
        assert_eq!(par_ok.health, ShareHealth::Healthy);
        let par_deg = alice.iter().find(|s| s.share == "pardeg").unwrap();
        assert_eq!(par_deg.health, ShareHealth::Degraded);
        // Read-only grant on ParDeg does not report ReadOnlyForNow.
        assert_eq!(par_deg.access, ShareAccessState::ReadOnly);
        assert_eq!(par_deg.editing_hold, None);
    }
}
