//! Linked servers, on one dashboard.
//!
//! An administrator links this server to another once:
//!
//! 1. This server signs in to the other as one of its administrators. The
//!    other shows a code, as it does when a desktop pairs.
//! 2. With that code this server pairs with the other, asking for the `peer`
//!    feature, and gets a device certificate from it.
//! 3. Over that certificate it asks the other to pair back, with a code it
//!    made for this alone. Nobody types that code: it travels only to the
//!    server this one has just paired with.
//!
//! Each server then holds the other's certificate authority and a device
//! certificate from it, and records the other in `peers`. The link row
//! belongs to the other server's device row, so removing that device on
//! either side ends the link there.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use enzimos_server_link as link;
use enzimos_server_protocol::{
    AppsOverview, DeviceFeature, NearbyServer, Peer, PeerCondition, PeerJoinFinish, PeerJoinStart,
    PeerJoinStarted, PeerLinkBack, PeerList, PeerPool, PeerState, PeerSummary, StorageOverview,
};
use serde_json::json;

use crate::auth::{Admin, Client, audit};
use crate::dashboard::Update;
use crate::devices::{self, DeviceAuth};
use crate::error::{Error, Result};
use crate::store::{self, PeerRow};
use crate::{AppState, random};

/// How long a linked server has to answer for the dashboard.
const SUMMARY_WAIT: Duration = Duration::from_secs(6);
/// How long the dashboard listens for servers announcing themselves.
const NEARBY_WAIT: Duration = Duration::from_secs(3);
const SERVICE_TYPE: &str = "_enzimos-server._tcp.local.";

/// A link this server started, waiting for the other server's code.
pub struct Join {
    pairing: link::Pairing,
    account_id: i64,
    expires_at: i64,
}

pub type Joins = HashMap<String, Join>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/peers", get(list))
        .route("/peers/nearby", get(nearby))
        .route("/peers/join", post(join_start))
        .route("/peers/join/{id}", post(join_finish).delete(join_cancel))
        .route("/peers/{id}", delete(unlink))
        .route("/peer/summary", get(summary))
        .route("/peer/link-back", post(link_back))
}

/// `host`, `host:port` or `[v6]:port`.
fn split_address(address: &str) -> Result<(String, u16)> {
    let bad = || Error::bad_request("invalid-address", "enter the server's name or address");
    let address = address.trim();
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or_else(bad)?;
        let port = match rest.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| bad())?,
            None if rest.is_empty() => link::PORT,
            None => return Err(bad()),
        };
        (host.to_owned(), port)
    } else if address.matches(':').count() == 1 {
        let (host, port) = address.split_once(':').ok_or_else(bad)?;
        (host.to_owned(), port.parse().map_err(|_| bad())?)
    } else {
        (address.to_owned(), link::PORT)
    };
    let valid = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    if !valid || port == 0 {
        return Err(bad());
    }
    Ok((host, port))
}

/// The other server's refusal or failure, as this server's answer.
fn link_error(e: link::Error) -> Error {
    match e {
        link::Error::Refused { status, code } => {
            let (code, message) = match code.as_str() {
                "wrong-credentials" => (
                    "wrong-credentials",
                    "wrong name or password on the other server",
                ),
                "totp-required" => (
                    "totp-required",
                    "the other server's account needs its second factor",
                ),
                "forbidden" => (
                    "forbidden",
                    "only an administrator of the other server can link it",
                ),
                "too-many-requests" => ("too-many-requests", "too many attempts; try again later"),
                "code-mismatch" => ("code-mismatch", "the codes did not match"),
                _ => ("refused", "the other server refused"),
            };
            let status = StatusCode::from_u16(status)
                .ok()
                .filter(|s| s.is_client_error())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            Error::new(status, code, message)
        }
        link::Error::CodeMismatch => Error::new(
            StatusCode::FORBIDDEN,
            "code-mismatch",
            "the codes did not match",
        ),
        link::Error::Unreachable(_) => Error::new(
            StatusCode::BAD_GATEWAY,
            "unreachable",
            "the other server did not answer",
        ),
        link::Error::Tls(_) | link::Error::Protocol(_) => Error::new(
            StatusCode::BAD_GATEWAY,
            "link-failed",
            "the other server answered unexpectedly",
        ),
    }
}

pub(crate) fn open_paired(state: &AppState, row: &PeerRow) -> Result<link::Paired> {
    let plain = state
        .sealer
        .open_sealed(&row.paired_sealed)
        .ok_or_else(|| Error::internal("a linked server's credentials cannot be opened"))?;
    serde_json::from_slice(&plain).map_err(Error::internal)
}

async fn join_start(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(req): Json<PeerJoinStart>,
) -> Result<(StatusCode, Json<PeerJoinStarted>)> {
    let (host, port) = split_address(&req.address)?;
    let this = state.name();
    let pairing = link::start_with(
        &host,
        port,
        req.name.trim(),
        &req.password,
        req.totp_code.as_deref(),
        &this,
        Some(&req.ca_fingerprint),
    )
    .await
    .map_err(link_error)?;
    let server = pairing.server.clone();
    if server.eq_ignore_ascii_case(&this) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "same-name",
            "both servers have the same name; rename one first",
        ));
    }
    let lookup = server.clone();
    let linked = state
        .store
        .run(move |conn| store::peers(conn))
        .await?
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&lookup));
    if linked {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already-linked",
            "this server is already linked",
        ));
    }
    let id = random::token();
    let expires_at = pairing.expires_at;
    {
        let mut joins = state.peer_joins.lock().expect("joins lock");
        let now = state.now();
        joins.retain(|_, j| j.expires_at > now);
        joins.insert(
            id.clone(),
            Join {
                pairing,
                account_id: admin.account.id,
                expires_at,
            },
        );
    }
    audit(
        &state,
        Some(admin.account.name),
        "peer-link-start",
        client,
        "ok",
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(PeerJoinStarted {
            join_id: id,
            server,
            expires_at,
        }),
    ))
}

async fn join_cancel(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let mut joins = state.peer_joins.lock().expect("joins lock");
    if joins
        .get(&id)
        .is_some_and(|j| j.account_id == admin.account.id)
    {
        joins.remove(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn join_finish(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Path(id): Path<String>,
    Json(req): Json<PeerJoinFinish>,
) -> Result<Json<Peer>> {
    let join = {
        let mut joins = state.peer_joins.lock().expect("joins lock");
        match joins.remove(&id) {
            Some(j) if j.account_id == admin.account.id && j.expires_at > state.now() => j,
            _ => {
                return Err(Error::new(
                    StatusCode::NOT_FOUND,
                    "no-link",
                    "this link has expired; start again",
                ));
            }
        }
    };
    let name = join.pairing.server.clone();
    let paired = link::finish(join.pairing, &req.code, &[DeviceFeature::Peer])
        .await
        .map_err(link_error)?;
    match pair_back(&state, &admin.account, &name, &paired).await {
        Ok(row) => {
            audit(
                &state,
                Some(admin.account.name.clone()),
                "peer-link",
                client,
                "ok",
            )
            .await;
            let _ = state.updates.send(Update::Devices);
            Ok(Json(peer_view(&state, &row).await))
        }
        Err(e) => {
            // Leave nothing half-linked on the other server.
            let _ = paired.unpair().await;
            audit(
                &state,
                Some(admin.account.name.clone()),
                "peer-link",
                client,
                "failed",
            )
            .await;
            Err(e)
        }
    }
}

/// Has the other server pair with this one, then records the link.
async fn pair_back(
    state: &AppState,
    account: &store::AccountRow,
    name: &str,
    paired: &link::Paired,
) -> Result<PeerRow> {
    let ca_fingerprint = state
        .pki
        .as_ref()
        .ok_or_else(|| Error::internal("Server identity unavailable"))?
        .ca_fingerprint()?;
    let (pairing_id, code, _) = devices::begin(state, account, name.to_owned(), true, true)?;
    let (host, port) = state.reach();
    let request = PeerLinkBack {
        host,
        port,
        pairing_id: pairing_id.clone(),
        ca_fingerprint,
        code,
    };
    let answer = async {
        paired
            .client()?
            .json::<serde_json::Value>("POST", "/api/v1/peer/link-back", Some(&request))
            .await
    }
    .await;
    let device_id = state
        .linked_devices
        .lock()
        .expect("linked devices lock")
        .remove(&pairing_id);
    state
        .pairings
        .lock()
        .expect("pairing lock")
        .remove(&pairing_id);
    let Some(device_id) = device_id else {
        answer.map_err(link_error)?;
        return Err(Error::internal("the other server did not pair back"));
    };
    let forget = |device_id: String| async move {
        let _ = state
            .store
            .run(move |conn| store::delete_device(conn, &device_id))
            .await;
    };
    if let Err(e) = answer {
        forget(device_id).await;
        return Err(link_error(e));
    }
    let row = PeerRow {
        id: random::token()[..16].to_owned(),
        name: name.to_owned(),
        device_id: device_id.clone(),
        linked_at: state.now(),
        linked_by: account.name.clone(),
        last_seen: state.now(),
        paired_sealed: state
            .sealer
            .seal(&serde_json::to_vec(paired).map_err(Error::internal)?),
    };
    let insert = row.clone();
    if let Err(e) = state
        .store
        .run(move |conn| store::insert_peer(conn, &insert))
        .await
    {
        forget(device_id).await;
        return Err(e);
    }
    Ok(row)
}

/// `POST /api/v1/peer/link-back`: a server that has just paired with this one
/// asks this one to pair back.
async fn link_back(
    State(state): State<AppState>,
    Client(client): Client,
    auth: DeviceAuth,
    Json(req): Json<PeerLinkBack>,
) -> Result<StatusCode> {
    auth.require(DeviceFeature::Peer)?;
    let (host, port) = split_address(&req.host)?;
    let port = if req.port == 0 { port } else { req.port };
    let device_id = auth.device.id.clone();
    let existing = state
        .store
        .run(move |conn| store::peers(conn))
        .await?
        .into_iter()
        .any(|p| p.device_id == device_id);
    if existing {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already-linked",
            "this server is already linked",
        ));
    }
    let paired = link::finish_started(
        &host,
        port,
        &req.pairing_id,
        &req.ca_fingerprint,
        &req.code,
        &[DeviceFeature::Peer],
    )
    .await
    .map_err(link_error)?;
    let row = PeerRow {
        id: random::token()[..16].to_owned(),
        name: auth.device.name.clone(),
        device_id: auth.device.id.clone(),
        linked_at: state.now(),
        linked_by: auth.account.name.clone(),
        last_seen: state.now(),
        paired_sealed: state
            .sealer
            .seal(&serde_json::to_vec(&paired).map_err(Error::internal)?),
    };
    let insert = row.clone();
    if let Err(e) = state
        .store
        .run(move |conn| store::insert_peer(conn, &insert))
        .await
    {
        let _ = paired.unpair().await;
        return Err(e);
    }
    audit(
        &state,
        Some(auth.account.name.clone()),
        "peer-link",
        client,
        "ok",
    )
    .await;
    let _ = state.updates.send(Update::Devices);
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/v1/peers/{id}`: ends the link on both servers. The other
/// server is told first; if it does not answer, the link ends here anyway
/// and it shows this server as unlinked.
async fn unlink(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let row = state
        .store
        .run(move |conn| store::peer(conn, &id))
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not-found", "no such server"))?;
    crate::replication::fence(&state, &row.device_id).await?;
    if let Ok(paired) = open_paired(&state, &row) {
        let _ = tokio::time::timeout(SUMMARY_WAIT, paired.unpair()).await;
    }
    let device_id = row.device_id.clone();
    state
        .store
        .run(move |conn| store::delete_device(conn, &device_id))
        .await?;
    let _ = state
        .updates
        .send(Update::DeviceRemoved(row.device_id.clone()));
    let _ = state.updates.send(Update::Devices);
    audit(
        &state,
        Some(admin.account.name),
        "peer-unlink",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

fn smart_peer_pools(status: &serde_json::Value) -> (Vec<PeerPool>, Vec<String>) {
    let mut pools = Vec::new();
    let mut attention = Vec::new();
    let Some(entries) = status["pools"].as_array() else {
        return (pools, attention);
    };
    for entry in entries {
        let Some(assessment) = crate::dashboard::assess_smart_pool(entry) else {
            continue;
        };
        let inv = &entry["inventory"];
        let name = assessment.name;
        let healthy = assessment.problem.is_none()
            && inv["health"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("ok"));
        let health = if healthy { "Healthy" } else { "Attention" }.to_string();
        if !healthy {
            attention.push(format!("Pool {name} needs attention"));
        }
        pools.push(PeerPool {
            name,
            health,
            size_bytes: entry["space"]["sizeBytes"].as_u64(),
            used_bytes: entry["space"]["usedBytes"].as_u64(),
        });
    }
    (pools, attention)
}

static LAST_SMART_POOLS: std::sync::LazyLock<std::sync::Mutex<Vec<PeerPool>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

/// Resolves Smart Pools for a peer summary, keeping the last known pools while
/// a storage change is running or status cannot be read.
fn resolve_smart_peer_pools(
    status: Option<&serde_json::Value>,
    cached: &mut Vec<PeerPool>,
) -> (Vec<PeerPool>, Vec<String>, bool) {
    let Some(status) = status else {
        return (cached.clone(), Vec::new(), false);
    };
    let busy = !status["activity"].is_null();
    let (pools, attention) = smart_peer_pools(status);
    if !pools.is_empty() {
        *cached = pools.clone();
        (pools, attention, busy)
    } else if busy && !cached.is_empty() {
        (cached.clone(), attention, true)
    } else if !busy {
        cached.clear();
        (Vec::new(), attention, false)
    } else {
        (Vec::new(), attention, true)
    }
}

fn pool_is_well(health: &str) -> bool {
    matches!(health.to_ascii_lowercase().as_str(), "online" | "healthy")
}

/// What this server tells the servers linked to it.
pub async fn this_summary(state: &AppState) -> PeerSummary {
    let stats = state.latest_stats.lock().expect("stats lock").clone();
    let mut attention = Vec::new();
    let mut pools = Vec::new();
    if let Ok(answer) = state.system.query("storage").await
        && let Ok(storage) = serde_json::from_value::<StorageOverview>(answer)
    {
        for pool in storage.pools {
            if !pool_is_well(&pool.health) || !pool.replaceable.is_empty() {
                attention.push(format!(
                    "Pool {} is {}",
                    pool.name,
                    pool.health.to_lowercase()
                ));
            }
            pools.push(PeerPool {
                name: pool.name,
                health: pool.health,
                size_bytes: (pool.size_bytes > 0).then_some(pool.size_bytes),
                used_bytes: (pool.size_bytes > 0).then_some(pool.used_bytes),
            });
        }
    }
    let smart_answer = state.system.query("smart-pool-status").await.ok();
    let (smart_pools, smart_attention, pools_busy) = {
        let mut cached = LAST_SMART_POOLS.lock().expect("smart pools cache lock");
        resolve_smart_peer_pools(smart_answer.as_ref(), &mut cached)
    };
    for sp in smart_pools {
        if !pools.iter().any(|p| p.name == sp.name) {
            pools.push(sp);
        }
    }
    attention.extend(smart_attention);
    if let Ok(answer) = state.system.query("disks").await
        && let Ok(disks) = serde_json::from_value::<Vec<enzimos_server_protocol::Disk>>(answer)
    {
        for disk in disks {
            if disk.health == enzimos_server_protocol::DiskHealth::Failing {
                attention.push(format!("Disk {} is failing", disk.name));
            }
        }
    }
    let (mut installed, mut running) = (0, 0);
    if let Ok(answer) = state
        .system
        .call(crate::system::Call::Query {
            name: "apps".into(),
            params: json!({ "refresh": false }),
        })
        .await
        && let Ok(apps) = serde_json::from_value::<AppsOverview>(answer)
    {
        for app in apps.installed {
            installed += 1;
            match app.status.as_str() {
                "running" => running += 1,
                "unhealthy" => attention.push(format!("{} is unhealthy", app.name)),
                _ => {}
            }
        }
    }
    let devices = state
        .store
        .run(|conn| store::devices(conn, None))
        .await
        .map(|rows| {
            rows.iter()
                .filter(|r| !r.features.contains(&DeviceFeature::Peer))
                .count() as u32
        })
        .unwrap_or(0);
    PeerSummary {
        name: state.name(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        uptime_seconds: stats.as_ref().map_or(0, |s| s.uptime_seconds),
        condition: if attention.is_empty() {
            PeerCondition::Good
        } else {
            PeerCondition::Attention
        },
        attention,
        pools,
        pools_busy,
        apps_installed: installed,
        apps_running: running,
        devices,
        cpu_percent: stats
            .as_ref()
            .map_or(0, |s| s.cpu_percent.round().clamp(0.0, 100.0) as u32),
        memory_total_bytes: stats.as_ref().map_or(0, |s| s.memory_total_bytes),
        memory_available_bytes: stats.as_ref().map_or(0, |s| s.memory_available_bytes),
    }
}

/// `GET /api/v1/peer/summary`, for linked servers.
async fn summary(State(state): State<AppState>, auth: DeviceAuth) -> Result<Json<PeerSummary>> {
    auth.require(DeviceFeature::Peer)?;
    Ok(Json(this_summary(&state).await))
}

async fn peer_view(state: &AppState, row: &PeerRow) -> Peer {
    let paired = open_paired(state, row).ok();
    let answer = match &paired {
        Some(paired) => {
            let fetch = async {
                paired
                    .client()?
                    .json::<PeerSummary>("GET", "/api/v1/peer/summary", None::<&()>)
                    .await
            };
            tokio::time::timeout(SUMMARY_WAIT, fetch)
                .await
                .unwrap_or_else(|_| Err(link::Error::Unreachable("timed out".into())))
        }
        None => Err(link::Error::Protocol("no credentials".into())),
    };
    let mut last_seen = row.last_seen;
    let (peer_state, summary) = match answer {
        Ok(summary) => {
            last_seen = state.now();
            let id = row.id.clone();
            let _ = state
                .store
                .run(move |conn| store::touch_peer(conn, &id, last_seen))
                .await;
            (PeerState::Online, Some(summary))
        }
        Err(link::Error::Refused {
            status: 401 | 403, ..
        }) => (PeerState::Unlinked, None),
        Err(_) => (PeerState::Unreachable, None),
    };
    Peer {
        id: row.id.clone(),
        name: row.name.clone(),
        host: paired.as_ref().map(|p| p.host.clone()).unwrap_or_default(),
        port: paired.as_ref().map_or(link::PORT, |p| p.port),
        linked_at: row.linked_at,
        linked_by: row.linked_by.clone(),
        last_seen,
        state: peer_state,
        summary,
    }
}

/// `GET /api/v1/peers`: this server and every linked server, asked at once.
async fn list(State(state): State<AppState>, _admin: Admin) -> Result<Json<PeerList>> {
    let rows = state.store.run(|conn| store::peers(conn)).await?;
    let (this, peers) = tokio::join!(
        this_summary(&state),
        futures_util::future::join_all(rows.iter().map(|row| peer_view(&state, row)))
    );
    Ok(Json(PeerList { this, peers }))
}

/// `GET /api/v1/peers/nearby`: servers announcing themselves on the local
/// network.
async fn nearby(State(state): State<AppState>, _admin: Admin) -> Result<Json<Vec<NearbyServer>>> {
    let linked: Vec<String> = state
        .store
        .run(|conn| store::peers(conn))
        .await?
        .into_iter()
        .map(|p| p.name.to_ascii_lowercase())
        .collect();
    let this = state.name().to_ascii_lowercase();
    let found = tokio::task::spawn_blocking(|| {
        let mut found: HashMap<String, (String, u16)> = HashMap::new();
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
            return found;
        };
        if let Ok(events) = daemon.browse(SERVICE_TYPE) {
            let deadline = std::time::Instant::now() + NEARBY_WAIT;
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                match events.recv_timeout(left) {
                    Ok(mdns_sd::ServiceEvent::ServiceResolved(service)) => {
                        let name = service
                            .fullname
                            .strip_suffix(&format!(".{SERVICE_TYPE}"))
                            .unwrap_or(&service.fullname)
                            .to_owned();
                        let host = service.host.trim_end_matches('.').to_owned();
                        found.insert(name, (host, service.port));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        let _ = daemon.shutdown();
        found
    })
    .await
    .map_err(Error::internal)?;
    let mut out: Vec<NearbyServer> = found
        .into_iter()
        .map(|(name, (host, port))| NearbyServer {
            linked: name.eq_ignore_ascii_case(&this) || linked.contains(&name.to_ascii_lowercase()),
            name,
            host,
            port,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            split_address("backup.local").unwrap(),
            ("backup.local".into(), 443)
        );
        assert_eq!(
            split_address(" 192.168.1.4:8443 ").unwrap(),
            ("192.168.1.4".into(), 8443)
        );
        assert_eq!(
            split_address("[fd00::4]:444").unwrap(),
            ("fd00::4".into(), 444)
        );
        assert_eq!(split_address("fd00::4").unwrap(), ("fd00::4".into(), 443));
        for bad in [
            "",
            "a b",
            "host:0",
            "host:x",
            "host/path",
            "[fd00::4",
            "x@y",
        ] {
            assert!(split_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pool_health() {
        assert!(pool_is_well("ONLINE"));
        assert!(pool_is_well("healthy"));
        assert!(!pool_is_well("DEGRADED"));
        assert!(!pool_is_well("degraded"));
    }
}

#[cfg(test)]
mod smart_pool_summary_tests {
    use super::*;

    #[test]
    fn smart_peer_pools_extracts_healthy_and_attention_pools() {
        let status = json!({
            "pools": [
                {
                    "pool": "sp-1",
                    "recordState": "current",
                    "inventory": { "name": "vault", "health": "ok" },
                    "space": { "sizeBytes": 2_000_000, "usedBytes": 123456 }
                },
                {
                    "pool": "sp-2",
                    "recordState": "needsDecision",
                    "decision": { "poolName": "archive" },
                    "inventory": { "name": "archive", "health": "degraded" },
                    "space": { "sizeBytes": 1_000_000, "usedBytes": null }
                },
                {
                    "pool": "sp-3",
                    "recordState": "destroyed",
                    "inventory": { "name": "gone", "health": "ok" }
                }
            ]
        });
        let (pools, attention) = smart_peer_pools(&status);
        assert_eq!(pools.len(), 2);
        assert_eq!(pools[0].name, "vault");
        assert_eq!(pools[0].health, "Healthy");
        assert_eq!(pools[0].size_bytes, Some(2_000_000));
        assert_eq!(pools[0].used_bytes, Some(123_456));
        assert_eq!(pools[1].name, "archive");
        assert_eq!(pools[1].health, "Attention");
        assert_eq!(pools[1].size_bytes, Some(1_000_000));
        assert_eq!(pools[1].used_bytes, None);
        assert_eq!(attention, vec!["Pool archive needs attention"]);
    }

    #[test]
    fn resolve_smart_peer_pools_keeps_last_known_while_busy() {
        let mut cache = Vec::new();
        let active_empty = json!({
            "activity": { "progress": "smart-pool-create" },
            "pools": []
        });
        let (pools, _, busy) = resolve_smart_peer_pools(Some(&active_empty), &mut cache);
        assert!(pools.is_empty());
        assert!(busy);

        let ready = json!({
            "activity": null,
            "pools": [{
                "pool": "sp-1",
                "recordState": "current",
                "inventory": { "name": "vault", "health": "ok" },
                "space": { "sizeBytes": 2_000_000, "usedBytes": 123456 }
            }]
        });
        let (pools, _, busy) = resolve_smart_peer_pools(Some(&ready), &mut cache);
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].name, "vault");
        assert!(!busy);

        let (pools, _, busy) = resolve_smart_peer_pools(Some(&active_empty), &mut cache);
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].name, "vault");
        assert!(busy);

        let confirmed_empty = json!({ "activity": null, "pools": [] });
        let (pools, _, busy) = resolve_smart_peer_pools(Some(&confirmed_empty), &mut cache);
        assert!(pools.is_empty());
        assert!(!busy);
    }
}
