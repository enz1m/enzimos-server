//! Pairing and paired devices.
//!
//! A desktop signs in with a server account, the server shows a six-digit
//! code to that account's open sessions, to administrators and on its
//! console, and the person types the code on the desktop. The two sides run
//! the handshake in [`enzimos_server_pairing`]; the server then signs the
//! desktop's certificate request with the device authority. From then on the
//! desktop authenticates with that certificate. Removing a device makes its
//! certificate useless at once, because every request looks the device up.

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use data_encoding::BASE64;
use enzimos_server_pairing as pairing;
use enzimos_server_protocol::{
    BackupRepository, Device, DeviceCredentials, DeviceFeature, DeviceInfo, DeviceList,
    DeviceQuota, DeviceShare, PairingAnswer, PairingExchange, PairingFinish, PairingResult,
    PairingStart, PairingStarted, PendingPairing, Role,
};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};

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
        .route("/device/events", get(device_events))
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
            audit(
                &state,
                Some(name),
                "pairing-start",
                client,
                "wrong-password",
            )
            .await;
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
    let answer = pairing::server_answer(&pairing.code, &id, &fingerprint, &message)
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

/// The shares `account` can open, from the root service.
async fn shares_for(state: &AppState, account: &str) -> Vec<DeviceShare> {
    let Ok(storage) = state.system.query("storage").await else {
        return Vec::new();
    };
    storage["shares"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|share| {
            let access = share["access"]
                .as_array()?
                .iter()
                .find(|a| a["user"] == account)?;
            Some(DeviceShare {
                name: share["name"].as_str()?.to_owned(),
                read_only: share["readOnly"].as_bool().unwrap_or(false)
                    || access["level"] != "write",
            })
        })
        .collect()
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
    })
}

async fn info(State(state): State<AppState>, auth: DeviceAuth) -> Result<Json<DeviceInfo>> {
    Ok(Json(device_info(&state, &auth.device).await?))
}

#[derive(serde::Deserialize)]
struct FeaturesRequest {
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
    let id = auth.device.id.clone();
    let stored = features.clone();
    state
        .store
        .run(move |conn| store::set_device_features(conn, &id, &stored))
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

/// `GET /api/v1/device/events`: server notifications for administrators'
/// devices, changes to this device's own credentials, and a shutdown on UPS
/// battery for devices on the same UPS. The stream ends
/// when the device is removed.
async fn device_events(
    State(state): State<AppState>,
    auth: DeviceAuth,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let admin = auth.account.role == Role::Admin;
    let notifications = auth.device.features.contains(&DeviceFeature::Notifications);
    let account = auth.account.name.clone();
    let device = auth.device.id.clone();
    let this_device = device.clone();
    let live = BroadcastStream::new(state.updates.subscribe()).filter_map(|u| u.ok());
    let stream = live
        .take_while(move |update| !matches!(update, Update::DeviceRemoved(id) if *id == device))
        .filter_map(move |update| {
            let event = match update {
                Update::Notification(n) if admin && notifications => {
                    Event::default().event("notification").json_data(n)
                }
                Update::Renamed(r) => Event::default().event("renamed").json_data(r),
                // Only computers the owner put on the same UPS shut down.
                Update::Power(p)
                    if p["devices"]
                        .as_array()
                        .is_some_and(|d| d.iter().any(|d| *d == *this_device)) =>
                {
                    Event::default().event("power").json_data(
                        serde_json::json!({ "reason": p["reason"], "inSeconds": p["inSeconds"], "cancel": p["cancel"] == true }),
                    )
                }
                Update::Credentials(name) if name == account => {
                    Ok(Event::default().event("credentials").data("changed"))
                }
                _ => return None,
            };
            event.ok().map(Ok)
        });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
