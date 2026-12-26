//! The dashboard's live data: system figures and notifications pushed as
//! server-sent events, the disk list, and the disk-health watcher.

use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Disk, DiskHealth, Notification, NotificationLevel, Pool, PoolCheck, PoolGlance, PoolKind,
    PoolState, SecondCopy, StorageOverview, SystemStats, VmBackupHealth,
};

use tokio_stream::Stream;

use crate::auth::{Admin, SignedIn};
use crate::error::{Error, Result};
use crate::stats::{Reading, Sampler};
use crate::{AppState, store};

/// How often system figures are sampled and pushed.
pub const STATS_INTERVAL: Duration = Duration::from_secs(2);
/// How often storage pool and disk health is polled for alerts.
pub const STORAGE_CHECK_INTERVAL: Duration = Duration::from_secs(15);
/// How often disk temperature history and maintenance tasks run.
pub const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// How long an unresolved storage incident waits before re-alerting channels.
pub const STORAGE_REALERT_INTERVAL: i64 = 6 * 60 * 60;

/// What the event stream carries.
#[derive(Debug, Clone)]
pub enum Update {
    Stats(SystemStats),
    /// The pools at a glance changed.
    Pools(Vec<PoolGlance>),
    Notification(Notification),
    /// A pairing is showing its code.
    Pairing(enzimos_server_protocol::PendingPairing),
    /// A pairing finished or expired, by id.
    PairingDone(String),
    /// The device list changed.
    Devices,
    /// An account's share password changed, by account name.
    Credentials(String),
    /// A device was removed, by id; its event stream ends.
    DeviceRemoved(String),
    /// The owner renamed the server: `{name, host, caPem}`. Paired devices
    /// move to the new name and trust the new CA.
    Renamed(serde_json::Value),
    /// The server shuts down on UPS battery: `{reason, inSeconds, devices}`.
    /// The listed paired computers, on the same UPS, shut down too.
    Power(serde_json::Value),
    /// A session ended or an account role changed; open event streams recheck authorization.
    SessionEnded,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/history", get(crate::history::query))
        .route("/settings/hardware", post(crate::history::hardware))
        .route("/events", get(events))
        .merge(crate::inbox::routes())
        .route("/disks", get(disks))
        .route("/disks/{id}/forget", post(forget_disk_route))
        .route("/disks/{id}/expect", post(expect_disk_route))
}

const EVENTS_RECHECK: Duration = Duration::from_secs(30);

async fn session_allows_events(
    state: &AppState,
    token_hash: [u8; 32],
    expected_role: enzimos_server_protocol::Role,
    cookie_session: bool,
) -> bool {
    let now = state.now();
    state
        .store
        .run(move |conn| {
            if cookie_session {
                Ok(store::session(conn, &token_hash)?.is_some_and(|row| {
                    row.account.role == expected_role
                        && !row.account.disabled
                        && row.last_seen >= now - crate::auth::IDLE_SECONDS
                        && row.created_at >= now - crate::auth::ABSOLUTE_SECONDS
                }))
            } else {
                use rusqlite::OptionalExtension;
                let row: Option<(String, bool, i64)> = conn
                    .query_row(
                        "SELECT a.role, a.disabled, k.expires FROM api_keys k
                         JOIN accounts a ON a.id = k.owner WHERE k.digest = ?1",
                        [token_hash.as_slice()],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                Ok(row.is_some_and(|(role, disabled, expires)| {
                    let role = if role == "admin" {
                        enzimos_server_protocol::Role::Admin
                    } else {
                        enzimos_server_protocol::Role::Member
                    };
                    role == expected_role && !disabled && expires > now
                }))
            }
        })
        .await
        .unwrap_or(false)
}

fn format_event(update: Update, admin: bool, account: &str) -> Option<Event> {
    let event = match update {
        Update::Stats(stats) => Event::default().event("stats").json_data(stats),
        Update::Pools(pools) if admin => Event::default().event("pools").json_data(pools),
        Update::Notification(n) if admin => Event::default().event("notification").json_data(n),
        Update::Pairing(p) if admin || p.account == account => {
            Event::default().event("pairing").json_data(p)
        }
        Update::PairingDone(id) => Ok(Event::default().event("pairing-done").data(id)),
        Update::Devices => Ok(Event::default().event("devices").data("changed")),
        _ => return None,
    };
    event.ok()
}

/// `GET /api/v1/events`: stats for signed-in users, pools and notifications for administrators, pairing codes for the account that is pairing and for
/// administrators; `devices` when the device list changes.
async fn events(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let expected_role = signed_in.account.role;
    let admin = expected_role == enzimos_server_protocol::Role::Admin;
    let account = signed_in.account.name.clone();
    let token_hash = signed_in.token_hash;
    let cookie_session = !signed_in.csrf_token.is_empty();
    let mut live = state.updates.subscribe();
    let stats = state.latest_stats.lock().expect("stats lock").clone();
    let pools = state.latest_pools.lock().expect("pools lock").clone();
    let latest = stats
        .map(Update::Stats)
        .into_iter()
        .chain([Update::Pools(pools)]);
    let (tx, rx) = tokio::sync::mpsc::channel(32);

    tokio::spawn(async move {
        for update in latest {
            if let Some(event) = format_event(update, admin, &account)
                && tx.send(Ok(event)).await.is_err()
            {
                return;
            }
        }
        let mut recheck = tokio::time::interval(EVENTS_RECHECK);
        recheck.tick().await;
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                _ = recheck.tick() => {
                    if !session_allows_events(&state, token_hash, expected_role, cookie_session).await {
                        break;
                    }
                }
                msg = live.recv() => match msg {
                    Ok(Update::SessionEnded) => {
                        if !session_allows_events(&state, token_hash, expected_role, cookie_session).await {
                            break;
                        }
                    }
                    Ok(update) => {
                        if let Some(event) = format_event(update, admin, &account)
                            && tx.send(Ok(event)).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if !session_allows_events(&state, token_hash, expected_role, cookie_session).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    Sse::new(tokio_stream::wrappers::ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn disks(State(state): State<AppState>, _signed_in: SignedIn) -> Result<Json<Vec<Disk>>> {
    Ok(Json(fetch_disks(&state).await?))
}

async fn fetch_disks(state: &AppState) -> Result<Vec<Disk>> {
    let answer = state.system.query("disks").await?;
    serde_json::from_value(answer).map_err(Error::internal)
}

#[derive(serde::Deserialize)]
struct ExpectDiskRequest {
    expected: bool,
}

/// Clears both the missing-disk incident and the expected-disk baseline for `disk_id`.
pub async fn forget_disk(state: &AppState, disk_id: &str) -> Result<()> {
    let seen_key = format!("disk_seen:{disk_id}");
    let expect_key = format!("disk_expect:{disk_id}");
    state
        .store
        .run(move |conn| {
            store::set_setting(conn, &seen_key, None)?;
            store::set_setting(conn, &expect_key, None)?;
            Ok(())
        })
        .await?;
    crate::inbox::clear(state, format!("disk-missing:{disk_id}")).await?;
    Ok(())
}

/// Disks that belong to any pool, and whether every pool could be read.
fn pool_disks(
    inventory: Option<&serde_json::Value>,
    storage: Option<&serde_json::Value>,
) -> (std::collections::HashSet<String>, bool) {
    let mut pool_member_ids = std::collections::HashSet::<String>::new();
    let mut smart_known = false;
    if let Some(pools) = inventory.and_then(|v| v["pools"].as_array()) {
        smart_known = true;
        for pool in pools {
            if matches!(
                pool["recordState"].as_str(),
                Some("destroyed" | "uncommitted" | "adopting")
            ) {
                continue;
            }
            let mut observed = false;
            if let Some(members) = pool["inventory"]["members"].as_array() {
                observed = true;
                for m in members {
                    if let Some(id) = m["disk"]["id"].as_str() {
                        pool_member_ids.insert(id.to_owned());
                    }
                }
            }
            if let Some(expected) = pool["decision"]["expected"].as_array() {
                observed = true;
                for item in expected {
                    if let Some(id) = item["expected"]["disk"]["id"].as_str() {
                        pool_member_ids.insert(id.to_owned());
                    }
                }
            }
            if !observed {
                smart_known = false;
            }
        }
    }
    let overview: Option<StorageOverview> =
        storage.and_then(|v| serde_json::from_value(v.clone()).ok());
    let classic_known = overview.is_some();
    if let Some(overview) = &overview {
        for pool in &overview.pools {
            for id in &pool.disks {
                pool_member_ids.insert(id.clone());
            }
            for id in &pool.replaceable {
                pool_member_ids.insert(id.clone());
            }
        }
    }
    (pool_member_ids, smart_known && classic_known)
}

fn validate_disk_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 200
        || id.chars().any(|c| {
            c == '/' || c.is_control() || c.is_whitespace() || matches!(c, '*' | '?' | '[' | ']')
        })
    {
        return Err(Error::bad_request("request-invalid", "not a disk id"));
    }
    Ok(())
}

async fn forget_disk_route(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>> {
    validate_disk_id(&id)?;
    let inventory = state.system.query("smart-pool-status").await.ok();
    let inventory = inventory.filter(|answer| answer["busy"] != true);
    let storage = state.system.query("storage").await.ok();
    let (members, known) = pool_disks(inventory.as_ref(), storage.as_ref());
    if members.contains(&id) {
        return Err(Error::new(
            axum::http::StatusCode::CONFLICT,
            "disk-in-pool",
            "a pool still uses this disk",
        ));
    }
    if !known {
        return Err(Error::new(
            axum::http::StatusCode::CONFLICT,
            "disk-pools-unknown",
            "the pools can't be checked right now",
        ));
    }
    forget_disk(&state, &id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn expect_disk_route(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
    Json(body): Json<ExpectDiskRequest>,
) -> Result<Json<serde_json::Value>> {
    validate_disk_id(&id)?;
    if !body.expected {
        forget_disk(&state, &id).await?;
        return Ok(Json(serde_json::json!({ "ok": true, "expected": false })));
    }
    let expect_key = format!("disk_expect:{id}");
    state
        .store
        .run(move |conn| store::set_setting(conn, &expect_key, Some("1")))
        .await?;
    if let Ok(disks) = fetch_disks(&state).await
        && let Some(disk) = disks.into_iter().find(|d| d.id == id)
    {
        let seen_key = format!("disk_seen:{}", disk.id);
        let seen_val = serde_json::json!({
            "name": disk.name,
            "model": disk.model,
            "serial": disk.serial,
            "source": "manual",
        })
        .to_string();
        state
            .store
            .run(move |conn| store::set_setting(conn, &seen_key, Some(&seen_val)))
            .await?;
    }
    Ok(Json(serde_json::json!({ "ok": true, "expected": true })))
}

/// Records a system notification for administrators.
pub async fn notify(
    state: &AppState,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    notify_about(state, "system", level, title, body).await
}

/// Records a notification about `event` (one of the protocol's `EVENTS`),
/// broadcasts it to administrators and hands it to the notification agents.
pub async fn notify_about(
    state: &AppState,
    event: &str,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    publish(state, event, None, level, title, body).await
}

fn severity_rank(level: &str) -> u8 {
    match level {
        "error" => 3,
        "warning" => 2,
        "info" => 1,
        _ => 0,
    }
}

async fn last_dispatched(state: &AppState, key: &str) -> Result<Option<i64>> {
    let setting_key = format!("alert_dispatched:{key}");
    let raw = state
        .store
        .run(move |conn| store::setting(conn, &setting_key))
        .await?;
    Ok(raw.and_then(|s| s.parse::<i64>().ok()))
}

async fn set_last_dispatched(state: &AppState, key: &str, at: Option<i64>) -> Result<()> {
    let setting_key = format!("alert_dispatched:{key}");
    let val = at.map(|t| t.to_string());
    state
        .store
        .run(move |conn| store::set_setting(conn, &setting_key, val.as_deref()))
        .await
}

async fn update_condition_silent(
    state: &AppState,
    event: &str,
    key: &str,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    let at = state.now();
    let kind = event.to_owned();
    let k = key.to_owned();
    let (notification, _) = state
        .store
        .run(move |conn| crate::inbox::record(conn, at, &kind, Some(&k), level, &title, &body))
        .await?;
    Ok(notification)
}

pub(crate) async fn condition(
    state: &AppState,
    event: &str,
    key: &str,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    let notification = publish(state, event, Some(key.to_owned()), level, title, body).await?;
    let active = matches!(level, NotificationLevel::Warning | NotificationLevel::Error)
        || (level == NotificationLevel::Info && key.starts_with("rebuild:"));
    if active {
        set_last_dispatched(state, key, Some(state.now())).await?;
    } else {
        set_last_dispatched(state, key, None).await?;
    }
    Ok(notification)
}

async fn publish(
    state: &AppState,
    event: &str,
    key: Option<String>,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    let at = state.now();
    let kind = event.to_owned();
    let (notification, resolved_from) = state
        .store
        .run(move |conn| {
            crate::inbox::record(conn, at, &kind, key.as_deref(), level, &title, &body)
        })
        .await?;
    // No receivers is fine: nobody is watching the dashboard right now.
    let _: std::result::Result<usize, _> = state
        .updates
        .send(Update::Notification(notification.clone()));
    crate::alerts::dispatch_with_level(
        state,
        event,
        &notification,
        resolved_from.unwrap_or(notification.level),
    );
    Ok(notification)
}

async fn reconcile_condition(
    state: &AppState,
    event: &str,
    key: &str,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<bool> {
    if let Some((old_level, old_title, old_body, last_updated)) =
        crate::inbox::active_state(state, key).await?
    {
        let dispatched = last_dispatched(state, key).await?.unwrap_or(last_updated);
        let escalated = severity_rank(store::level_name(level)) > severity_rank(&old_level)
            || old_title != title;
        let due = state.now().saturating_sub(dispatched) >= STORAGE_REALERT_INTERVAL;
        if !escalated && !due {
            let text_changed = old_level != store::level_name(level) || old_body != body;
            if text_changed {
                update_condition_silent(state, event, key, level, title, body).await?;
            }
            return Ok(false);
        }
    }
    condition(state, event, key, level, title, body).await?;
    Ok(true)
}

async fn resolve_condition(
    state: &AppState,
    event: &str,
    key: &str,
    title: String,
    body: String,
) -> Result<bool> {
    if !crate::inbox::active(state, key).await? {
        return Ok(false);
    }
    condition(state, event, key, NotificationLevel::Success, title, body).await?;
    Ok(true)
}

fn health_name(health: DiskHealth) -> &'static str {
    match health {
        DiskHealth::Good => "good",
        DiskHealth::Attention => "attention",
        DiskHealth::Failing => "failing",
        DiskHealth::Unknown => "unknown",
    }
}

fn pool_space_percent(used_bytes: u64, size_bytes: u64) -> u64 {
    if size_bytes == 0 {
        0
    } else {
        ((u128::from(used_bytes) * 100) / u128::from(size_bytes)).min(100) as u64
    }
}

fn glance_percent(used_bytes: u64, size_bytes: u64) -> Option<u8> {
    (size_bytes > 0).then(|| pool_space_percent(used_bytes, size_bytes) as u8)
}

fn smart_glance(pool: &serde_json::Value, assessment: &SmartPoolAssessment) -> PoolGlance {
    let bytes = |key: &str| pool["space"][key].as_u64().unwrap_or(0);
    PoolGlance {
        name: assessment.name.clone(),
        used_percent: glance_percent(bytes("usedBytes"), bytes("sizeBytes")),
        state: match &assessment.problem {
            _ if pool["recordState"] == "locked" => PoolState::Locked,
            Some((NotificationLevel::Error, ..)) => PoolState::Problem,
            Some(_) => PoolState::Attention,
            None => PoolState::Good,
        },
    }
}

fn classic_glance(pool: &Pool) -> PoolGlance {
    let failed_check = |check: &PoolCheck| check.last_result.as_deref() == Some("failed");
    PoolGlance {
        name: pool.name.clone(),
        used_percent: glance_percent(pool.used_bytes, pool.size_bytes),
        state: if pool.locked == Some(true) {
            PoolState::Locked
        } else if pool.health != "online" || !pool.replaceable.is_empty() {
            PoolState::Problem
        } else if pool.checks.iter().any(failed_check) {
            PoolState::Attention
        } else {
            PoolState::Good
        },
    }
}

/// Tells open dashboards about the pools, but only when something changed.
fn publish_pools(state: &AppState, mut pools: Vec<PoolGlance>) {
    pools.sort_by(|a, b| a.name.cmp(&b.name));
    let mut latest = state.latest_pools.lock().expect("pools lock");
    if *latest != pools {
        latest.clone_from(&pools);
        let _ = state.updates.send(Update::Pools(pools));
    }
}

/// The fullness level (0, 85 or 95) to record next, and the level to announce.
/// A level holds until usage is five points below it, so a pool that hovers
/// around a limit is announced once.
fn pool_space_transition(previous: u8, used_bytes: u64, size_bytes: u64) -> (u8, Option<u8>) {
    let at_least = |level: u8| {
        size_bytes > 0 && u128::from(used_bytes) * 100 >= u128::from(size_bytes) * u128::from(level)
    };
    let next = [enzimos_server_protocol::POOL_ALMOST_FULL, 85]
        .into_iter()
        .find(|level| {
            at_least(if previous >= *level {
                level - 5
            } else {
                *level
            })
        })
        .unwrap_or(0);
    (next, (next > previous).then_some(next))
}

/// Says once a day that a folder lost old snapshots to make room.
async fn report_trimmed_snapshots(state: &AppState, folder: &serde_json::Value) -> Result<()> {
    let (Some(id), Some(name), Some(at)) = (
        folder["id"].as_str(),
        folder["name"].as_str(),
        folder["snapshotsTrimmedAt"].as_i64(),
    ) else {
        return Ok(());
    };
    let key = format!("snapshots_trimmed:{id}");
    let lookup = key.clone();
    let last: i64 = state
        .store
        .run(move |conn| store::setting(conn, &lookup))
        .await?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if at < last + 86_400 {
        return Ok(());
    }
    state
        .store
        .run(move |conn| store::set_setting(conn, &key, Some(&at.to_string())))
        .await?;
    notify_about(
        state,
        "pools",
        NotificationLevel::Warning,
        format!("Older snapshots of {name} were removed early"),
        "The pool is short of space. Delete files you don't need or add a disk to keep more snapshots."
            .into(),
    )
    .await?;
    Ok(())
}

/// Files somebody saved while the pool's storage was closed. Only memory holds
/// them, so they are gone after the next restart.
async fn report_stray_files(state: &AppState, pool: &str, paths: &serde_json::Value) -> Result<()> {
    for path in paths.as_array().into_iter().flatten() {
        let Some(path) = path.as_str() else {
            continue;
        };
        let key = format!("stray_files:{path}");
        let lookup = key.clone();
        if state
            .store
            .run(move |conn| store::setting(conn, &lookup))
            .await?
            .is_some()
        {
            continue;
        }
        notify_about(
            state,
            "pools",
            NotificationLevel::Warning,
            format!("Files for {pool} were saved outside the pool"),
            format!(
                "They were written while its storage was closed and are now in {path} on the server. Copy what you need from there before you restart the server: a restart deletes them."
            ),
        )
        .await?;
        state
            .store
            .run(move |conn| store::set_setting(conn, &key, Some("1")))
            .await?;
    }
    Ok(())
}

async fn report_full(state: &AppState, folder: &serde_json::Value) -> Result<()> {
    let (Some(id), Some(name), Some(full)) = (
        folder["id"].as_str(),
        folder["name"].as_str(),
        folder["full"].as_bool(),
    ) else {
        return Ok(());
    };
    let key = format!("folder-full:{id}");
    let known = crate::inbox::active(state, &key).await?;
    if full && !known && folder["retainedUntil"].is_null() {
        let held = if folder["snapshots"].as_u64() > Some(0) {
            " Deleted files keep taking up space while a snapshot still holds them. If deleting doesn't help, remove the oldest snapshots."
        } else {
            ""
        };
        let title = format!("{name} is full");
        let body = format!(
            "Nothing more can be saved in this folder. Delete files or add a disk. You can go on opening files.{held}"
        );
        condition(state, "pools", &key, NotificationLevel::Error, title, body).await?;
    } else if !full && known {
        let title = format!("You can save to {name} again");
        let body = "The folder has free space again.".into();
        resolve_condition(state, "pools", &key, title, body).await?;
    }
    Ok(())
}

/// Since when a pool's snapshots wait for something only a person can solve,
/// and when they last did.
#[derive(Clone, Copy)]
struct Stuck {
    since: Option<i64>,
    last: i64,
}

/// By pool id.
static STUCK: LazyLock<Mutex<HashMap<String, Stuck>>> = LazyLock::new(Default::default);

/// Whether to say that snapshots wait, or that they go on. Neither at first:
/// room can come back within minutes, and after a restart of the service no
/// reason is known yet.
fn snapshots_stuck(known: Option<Stuck>, waiting: bool, now: i64) -> (Stuck, Option<bool>) {
    let mut known = known.unwrap_or(Stuck {
        since: None,
        last: now,
    });
    if waiting {
        known.last = now;
        let since = *known.since.get_or_insert(now);
        return (known, (now >= since + 3600).then_some(true));
    }
    if now < known.last + 600 {
        return (known, None);
    }
    known.since = None;
    (known, Some(false))
}

async fn report_stuck_snapshots(state: &AppState, pool: &serde_json::Value) -> Result<()> {
    let (Some(id), Some(name)) = (pool["pool"].as_str(), pool["inventory"]["name"].as_str()) else {
        return Ok(());
    };
    let folders = pool["inventory"]["folders"].as_array();
    let waiting = |reason: &str| {
        folders
            .into_iter()
            .flatten()
            .find(|f| f["snapshotWaiting"] == reason)
            .and_then(|f| f["name"].as_str())
    };
    let body = if waiting("clock").is_some() {
        Some(
            "There is too little space, and old snapshots stay because the server's clock isn't set from the internet. Connect the server to the internet, delete files you don't need or add a disk."
                .to_owned(),
        )
    } else if waiting("room").is_some() {
        Some("There is too little space. Delete files you don't need or add a disk.".to_owned())
    } else {
        waiting("limit").map(|folder| {
            format!(
                "{folder} has 256 snapshots, which is the most it can have. Remove some of them."
            )
        })
    };
    let say = {
        let mut stuck = STUCK.lock().unwrap_or_else(|e| e.into_inner());
        let (next, say) = snapshots_stuck(stuck.get(id).copied(), body.is_some(), unix_now());
        stuck.insert(id.to_owned(), next);
        say
    };
    let key = format!("snapshots:{id}");
    match (say, body) {
        (Some(true), Some(body)) => {
            let title = format!("No new snapshots in pool {name}");
            let level = NotificationLevel::Warning;
            match crate::inbox::active_state(state, &key).await? {
                None => {
                    condition(state, "pools", &key, level, title, body).await?;
                }
                Some((_, _, old, _)) if old != body => {
                    update_condition_silent(state, "pools", &key, level, title, body).await?;
                }
                Some(_) => {}
            }
        }
        (Some(false), _) => {
            let title = format!("Snapshots in pool {name} no longer wait");
            resolve_condition(state, "pools", &key, title, String::new()).await?;
        }
        _ => {}
    }
    Ok(())
}

async fn check_pool_space(
    state: &AppState,
    name: &str,
    used_bytes: u64,
    size_bytes: u64,
    largest_folder: Option<&str>,
) -> Result<()> {
    if size_bytes == 0 {
        return Ok(());
    }
    let setting_key = format!("pool_space_level:{name}");
    let lookup = setting_key.clone();
    let prev: u8 = state
        .store
        .run(move |conn| store::setting(conn, &lookup))
        .await?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let (next, notify) = pool_space_transition(prev, used_bytes, size_bytes);
    if next != prev {
        let k = setting_key.clone();
        let val = next.to_string();
        state
            .store
            .run(move |conn| store::set_setting(conn, &k, Some(&val)))
            .await?;
    }
    let pct = pool_space_percent(used_bytes, size_bytes);
    let cond_key = format!("pool-space:{name}");
    if let Some(level) = notify {
        let (notif_level, title) = if level >= enzimos_server_protocol::POOL_ALMOST_FULL {
            (
                NotificationLevel::Error,
                format!("Pool {name} is almost full ({pct}%)"),
            )
        } else {
            (
                NotificationLevel::Warning,
                format!("Pool {name} is running low on space ({pct}%)"),
            )
        };
        let folder_hint = largest_folder
            .map(|f| format!(" Largest folder: {f}."))
            .unwrap_or_default();
        let body = format!(
            "Pool {name} is {pct}% full.{folder_hint} Delete unused files and old snapshots, or add space, to avoid failed writes."
        );
        condition(state, "pools", &cond_key, notif_level, title, body).await?;
    } else if next == 0 && prev > 0 {
        resolve_condition(
            state,
            "pools",
            &cond_key,
            format!("Pool {name} has free space again"),
            format!("Pool {name} is now {pct}% full."),
        )
        .await?;
    }
    Ok(())
}

/// `ok`, `warning` or `critical` for a temperature against the limits
/// (`hddWarning`, `hddCritical`, `ssdWarning`, `ssdCritical`).
pub fn temperature_level(
    celsius: i64,
    rotational: bool,
    limits: &serde_json::Value,
) -> &'static str {
    let limit = |key: &str, default: i64| limits[key].as_i64().unwrap_or(default);
    let (warning, critical) = if rotational {
        (limit("hddWarning", 45), limit("hddCritical", 55))
    } else {
        (limit("ssdWarning", 60), limit("ssdCritical", 70))
    };
    if celsius >= critical {
        "critical"
    } else if celsius >= warning {
        "warning"
    } else {
        "ok"
    }
}

/// What a change of the UPS's state is worth telling, if anything.
pub fn ups_message(
    before: &str,
    now: &str,
    charge: Option<f64>,
) -> Option<(NotificationLevel, String, String)> {
    let charge = charge
        .map(|c| format!(" The battery is at {c:.0}%."))
        .unwrap_or_default();
    match (before, now) {
        (b, "battery") if b != "battery" && b != "low" => Some((
            NotificationLevel::Warning,
            "The server is running on its UPS battery".into(),
            format!("The power seems to be out.{charge}"),
        )),
        (_, "low") if before != "low" => Some((
            NotificationLevel::Error,
            "The UPS battery is low".into(),
            format!("The server shuts down before it runs out.{charge}"),
        )),
        ("battery" | "low", "mains") => Some((
            NotificationLevel::Success,
            "The power is back".into(),
            format!("The server runs on mains power again.{charge}"),
        )),
        (b, "unreachable") if b != "unreachable" && !b.is_empty() => Some((
            NotificationLevel::Warning,
            "The server can't reach its UPS".into(),
            "Check the UPS's cable or network connection.".into(),
        )),
        _ => None,
    }
}

/// Every five seconds: tells about the UPS changing state, and when the
/// server decides to shut down on battery, tells everyone and every paired
/// device once.
fn spawn_ups_watch(state: AppState) {
    tokio::spawn(async move {
        let mut before = String::new();
        let mut told: Option<(i64, bool)> = None;
        let mut last_cancel: Option<i64> = None;
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            let Ok(ups) = state.system.query("ups").await else {
                continue;
            };
            let Some(now) = ups["status"]["state"].as_str().map(String::from) else {
                before.clear();
                continue;
            };
            if let Some((level, title, body)) =
                ups_message(&before, &now, ups["status"]["charge"].as_f64())
            {
                let _ = condition(&state, "power", "ups:battery", level, title, body).await;
            } else if now == "mains" && before != "mains" {
                let _ = crate::inbox::clear(&state, "ups:battery".into()).await;
            }
            if now == "mains" && before != "mains" {
                let _ = crate::inbox::clear(&state, "ups:shutdown".into()).await;
            }
            before = now;
            // One announcement per shutdown, with the root service's own
            // deadline; and one when power coming back calls it off.
            let shutdown = &ups["shuttingDown"];
            let key = shutdown["at"]
                .as_i64()
                .map(|at| (at, shutdown["emergency"] == true));
            if let Some((at, emergency)) = key
                && told != Some((at, emergency))
            {
                told = Some((at, emergency));
                let reason = shutdown["reason"].as_str().unwrap_or("the UPS battery");
                let left = (at - unix_now()).max(0);
                let when = if left < 15 {
                    "Now".to_owned()
                } else {
                    format!("In {left} seconds")
                };
                let _ = condition(
                    &state,
                    "power",
                    "ups:shutdown",
                    NotificationLevel::Error,
                    "The server is shutting down on UPS battery".into(),
                    format!("{when}: {reason}. Paired computers on the same UPS shut down too."),
                )
                .await;
                let _ = state.updates.send(Update::Power(
                    serde_json::json!({ "reason": reason, "inSeconds": left, "devices": ups["settings"]["devices"] }),
                ));
            }
            let cancelled = ups["cancelledAt"].as_i64();
            if cancelled.is_some() && cancelled != last_cancel && told.is_some() {
                told = None;
                let _ = condition(
                    &state,
                    "power",
                    "ups:shutdown",
                    NotificationLevel::Success,
                    "Shutdown called off".into(),
                    "The power came back before the server shut down.".into(),
                )
                .await;
                let _ = state.updates.send(Update::Power(
                    serde_json::json!({ "cancel": true, "devices": ups["settings"]["devices"] }),
                ));
            }
            last_cancel = cancelled;
        }
    });
}

async fn observe(
    state: &AppState,
    event: &str,
    key: &str,
    name: &str,
    problem: Option<&str>,
    level: NotificationLevel,
) -> Result<()> {
    let active = crate::inbox::active(state, key).await?;
    if active == problem.is_some() {
        return Ok(());
    }
    let (severity, title, body) = match problem {
        Some(reason) => (
            level,
            format!("{name} · {reason}"),
            format!("Check the status of {name}."),
        ),
        None => (
            NotificationLevel::Success,
            format!(
                "{name} · {}",
                if event == "pools" {
                    "Activity ended"
                } else {
                    "Recovered"
                }
            ),
            format!("{name} is no longer reporting a problem."),
        ),
    };
    condition(state, event, key, severity, title, body).await?;
    Ok(())
}

async fn check_workloads(state: &AppState) -> Result<()> {
    use crate::system::Call;
    use serde_json::json;
    let (apps, vms, backups) = tokio::join!(
        crate::apps::query(state, "apps", json!({"dashboard":true,"refresh":false})),
        state.system.query("vms"),
        state
            .system
            .call(Call::AppBackup(json!({"action":"results"})))
    );
    let apps = apps.ok().and_then(|v| serde_json::from_value(v).ok());
    let vms = vms.ok().and_then(|v| serde_json::from_value(v).ok());
    if let Some(overview) = &vms
        && let Err(e) = crate::vms::record_metrics(state, overview).await
    {
        tracing::warn!(message=%e.message,"VM history collection failed");
    }
    let mut present = std::collections::HashSet::new();
    let mut names = std::collections::HashMap::new();
    for w in crate::vms::workload_list(apps.as_ref(), vms.as_ref()).items {
        let key = format!("{}:{}", w.kind, w.id);
        names.insert(key.clone(), w.name.clone());
        present.insert(key.clone());
        present.insert(format!("backup:{key}"));
        let event = if w.kind == "app" { "apps" } else { "vms" };
        let problem = match w.status.as_str() {
            "unhealthy" => Some("Unhealthy"),
            "crashed" => Some("Crashed"),
            "unavailable" => Some("Unavailable"),
            "running" | "stopped" | "paused" => None,
            _ => continue,
        };
        observe(
            state,
            event,
            &key,
            &w.name,
            problem,
            NotificationLevel::Error,
        )
        .await?;
    }
    crate::inbox::reconcile_workloads(state, apps.is_some(), vms.is_some(), present).await?;
    for vm in vms.iter().flat_map(|v| &v.vms) {
        if let Some(health) = &vm.backup_health {
            check_vm_backups(state, &vm.name, health).await?;
        }
    }
    if let Ok(serde_json::Value::Object(results)) = backups {
        for (item, result) in results {
            let Some(at) = result["at"].as_i64() else {
                continue;
            };
            let key = format!("backup:{item}");
            let lookup = key.clone();
            let stamp = at.to_string();
            if state
                .store
                .run(move |db| store::setting(db, &lookup))
                .await?
                .as_ref()
                == Some(&stamp)
            {
                continue;
            }
            let action = if result["action"] == "restore" {
                "Restore"
            } else {
                "Backup"
            };
            let name = names
                .get(&item)
                .map(String::as_str)
                .unwrap_or_else(|| item.split_once(':').map_or(item.as_str(), |(_, id)| id));
            let (level, status) = match result["status"].as_str() {
                Some("complete") => (NotificationLevel::Success, "completed"),
                Some("Cancelled") | None => continue,
                _ => (NotificationLevel::Error, "failed"),
            };
            condition(
                state,
                "backups",
                &key,
                level,
                format!("{action} of {name} {status}"),
                "Open Backups to review the job details.".into(),
            )
            .await?;
            state
                .store
                .run(move |db| store::set_setting(db, &key, Some(&stamp)))
                .await?;
        }
    }
    Ok(())
}

/// Tells once when a VM's backups fail or stop, and once when they work again.
async fn check_vm_backups(state: &AppState, name: &str, health: &VmBackupHealth) -> Result<()> {
    let key = format!("backup:vm:{name}");
    let raised = crate::inbox::active_state(state, &key).await?;
    let (level, title) = match (health.failed_at.is_some(), health.overdue) {
        (true, _) => (NotificationLevel::Error, format!("Backup of {name} failed")),
        (false, true) => (
            NotificationLevel::Warning,
            format!("Backup of {name} is overdue"),
        ),
        (false, false) => {
            if raised.is_some_and(|(.., at)| health.last_at.is_some_and(|last| last > at)) {
                let title = format!("Backup of {name} completed");
                resolve_condition(state, "backups", &key, title, String::new()).await?;
            }
            return Ok(());
        }
    };
    if raised.is_none() {
        let body = "Open the VM's Backups to see why.".into();
        condition(state, "backups", &key, level, title, body).await?;
    }
    Ok(())
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Tells once when each disk burn-in ends.
async fn check_burn_ins(state: &AppState) {
    let Ok(list) = state.system.query("burn-ins").await else {
        return;
    };
    for b in list.as_array().into_iter().flatten() {
        let (Some(result), Some(disk), Some(started)) = (
            b["result"].as_str(),
            b["disk"].as_str(),
            b["started"].as_i64(),
        ) else {
            continue;
        };
        let key = format!("burn-in:{disk}:{started}");
        let lookup = key.clone();
        if state
            .store
            .run(move |conn| store::setting(conn, &lookup))
            .await
            .ok()
            .flatten()
            .is_some()
        {
            continue;
        }
        let label = format!(
            "{} ({})",
            b["model"].as_str().unwrap_or("disk"),
            b["serial"].as_str().unwrap_or("")
        );
        let detail = b["detail"].as_str().unwrap_or("").to_owned();
        let (level, title) = match result {
            "passed" => (
                NotificationLevel::Success,
                format!("Disk {label} passed its burn-in"),
            ),
            "stopped" => (
                NotificationLevel::Warning,
                format!("The burn-in of {label} stopped"),
            ),
            _ => (
                NotificationLevel::Error,
                format!("Disk {label} failed its burn-in"),
            ),
        };
        let _ = state
            .store
            .run(move |conn| store::set_setting(conn, &key, Some("1")))
            .await;
        let _ = condition(
            state,
            "burn-in",
            &format!("burn-in:{disk}"),
            level,
            title,
            detail,
        )
        .await;
    }
}

/// Tells when a disk gets too warm, gets hot, or cools down again.
async fn check_temperatures(state: &AppState, disks: &[Disk]) {
    let limits = state
        .system
        .query("smart-settings")
        .await
        .unwrap_or_default();
    for disk in disks {
        let Some(celsius) = disk.temperature_celsius else {
            continue;
        };
        let level = temperature_level(celsius, disk.rotational, &limits);
        let key = format!("temperature:{}", disk.id);
        let lookup = key.clone();
        let Ok(previous) = state
            .store
            .run(move |conn| store::setting(conn, &lookup))
            .await
        else {
            continue;
        };
        let previous = previous.unwrap_or_else(|| "ok".into());
        if previous == level {
            continue;
        }
        let label = disk_label(&disk.model, &disk.serial, &disk.name, &disk.id);
        let message = match level {
            "critical" => Some((NotificationLevel::Error, format!("Disk {label} is too hot: {celsius} °C"), "Check the fans and the air flow now; heat this high shortens a disk's life and can make it fail.".to_owned())),
            "warning" => Some((NotificationLevel::Warning, format!("Disk {label} is warm: {celsius} °C"), "Check that the case fans run and nothing blocks the air.".to_owned())),
            "ok" => Some((NotificationLevel::Success, format!("Disk {label} has cooled down"), format!("It is at {celsius} °C again."))),
            _ => None,
        };
        let stored = level.to_owned();
        let incident = key.clone();
        let _ = state
            .store
            .run(move |conn| store::set_setting(conn, &key, Some(&stored)))
            .await;
        if let Some((level, title, body)) = message {
            let _ = condition(state, "temperature", &incident, level, title, body).await;
        }
    }
}

// Only label current cache legs. Never infer ownership from a model or a
// transient Linux device name. If inventory is unavailable, still alert.
fn cache_owner(status: &serde_json::Value, disk_id: &str) -> Option<String> {
    status["pools"].as_array()?.iter().find_map(|pool| {
        let inv = &pool["inventory"];
        let member = inv["members"]
            .as_array()?
            .iter()
            .find(|m| m["disk"]["id"] == disk_id)?;
        let guid = member["records_guid"].as_str()?;
        let cache = inv["cacheAttachments"].as_array()?.iter().find(|c| {
            c["cacheMembers"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == guid))
        })?;
        Some(format!(
            "Cache SSD for {} (home {})",
            inv["name"].as_str()?,
            cache["homeId"].as_str()?
        ))
    })
}

/// Assessed notification state for one Smart Pool status entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartPoolAssessment {
    pub key: String,
    pub name: String,
    pub problem: Option<(NotificationLevel, String, String)>,
    pub rebuilding: Option<bool>,
    /// Only the end of the check tells whether all is well.
    pub checking: bool,
    /// Only a check after an unclean stop pauses saving, and it starts by itself.
    pub settling: bool,
    pub disk_missing: bool,
}

/// How long a pool may take after an unclean stop before that is a problem.
const SETTLE: Duration = Duration::from_secs(60);

impl SmartPoolAssessment {
    /// Reports a pool that is still settling after `SETTLE`.
    fn settle(mut self, now: std::time::Instant) -> Self {
        static SINCE: LazyLock<Mutex<HashMap<String, std::time::Instant>>> =
            LazyLock::new(Mutex::default);
        let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
        if !self.settling {
            since.remove(&self.key);
        } else if now.duration_since(*since.entry(self.key.clone()).or_insert(now)) >= SETTLE {
            self.settling = false;
            self.problem = Some(frozen(&self.name));
        }
        self
    }
}

fn frozen(name: &str) -> (NotificationLevel, String, String) {
    (
        NotificationLevel::Error,
        format!("Smart Pool {name} is frozen"),
        format!(
            "Writes to {name} are paused until its parity or scrub issue is resolved. Open Pools to review."
        ),
    )
}

fn format_missing_members(decision: &serde_json::Value) -> String {
    let Some(expected) = decision["expected"].as_array() else {
        return String::new();
    };
    let mut missing = Vec::new();
    let mut conflicts = 0usize;
    for item in expected {
        match item["state"].as_str() {
            Some("missing") => {
                let d = &item["expected"]["disk"];
                let model = d["model"].as_str().unwrap_or_default().trim();
                let serial = d["serial"].as_str().unwrap_or_default().trim();
                let name = d["name"].as_str().unwrap_or_default().trim();
                let label = match (model.is_empty(), serial.is_empty(), name.is_empty()) {
                    (false, false, _) => format!("{model} ({serial})"),
                    (false, true, false) => format!("{model} ({name})"),
                    (false, true, true) => model.to_owned(),
                    (true, false, _) => serial.to_owned(),
                    (true, true, false) => name.to_owned(),
                    (true, true, true) => "unknown disk".to_owned(),
                };
                missing.push(label);
            }
            Some("conflict" | "ambiguous") => conflicts += 1,
            _ => {}
        }
    }
    if !missing.is_empty() {
        let count = missing.len();
        let prefix = if count == 1 {
            "1 disk is".to_owned()
        } else {
            format!("{count} disks are")
        };
        let listed = missing
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return format!("{prefix} missing ({listed}). ");
    }
    if conflicts > 0 {
        let prefix = if conflicts == 1 {
            "1 disk has".to_owned()
        } else {
            format!("{conflicts} disks have")
        };
        return format!("{prefix} conflicting or ambiguous identity. ");
    }
    String::new()
}

/// Evaluates one pool entry from `smart-pool-status` into an optional health
/// problem and rebuild flag. Returns `None` for pools that are not enrolled
/// (destroyed, uncommitted, or adopting).
pub fn assess_smart_pool(pool: &serde_json::Value) -> Option<SmartPoolAssessment> {
    assess_smart_pool_with_name(pool, None)
}

fn unchecked_files(found: &serde_json::Value) -> Option<String> {
    let files = found["unchecked"].as_array().into_iter().flatten();
    let files: Vec<&str> = files.filter_map(|f| f.as_str()).take(5).collect();
    (!files.is_empty()).then(|| files.join(", "))
}

fn disks_named(
    found: &serde_json::Value,
    key: &str,
    of: &dyn Fn(&serde_json::Value) -> bool,
) -> Vec<String> {
    let all = found[key].as_array().into_iter().flatten();
    all.filter(|d| of(d))
        .map(|d| {
            let text = |key: &str| d[key].as_str().unwrap_or_default();
            disk_label(text("model"), text("serial"), "", "a disk")
        })
        .collect()
}

fn damaged_again(disk: &serde_json::Value) -> bool {
    let history = disk["history"].as_array().into_iter().flatten();
    history.filter(|e| e["damaged"].as_u64() > Some(0)).count() > 1
}

/// Files that stay damaged although the pool itself works again.
fn damaged_files(
    pool: &str,
    found: &serde_json::Value,
    check: &serde_json::Value,
) -> Option<(NotificationLevel, String, String)> {
    let count = |key: &str| found[key].as_u64().unwrap_or(0);
    let files = match count("damaged") + count("unlisted") {
        0 => return None,
        1 => "1 file is damaged".to_owned(),
        n => format!("{n} files are damaged"),
    };
    let mut body =
        format!("{files}. Open Pools to see which, and restore what you still need from a backup.");
    let worn = disks_named(check, "repaired", &damaged_again);
    if !worn.is_empty() {
        body += &format!(
            " A disk keeps returning damaged data. Replace it: {}.",
            worn.join(", ")
        );
    }
    Some((
        NotificationLevel::Warning,
        format!("Smart Pool {pool} has damaged files"),
        body,
    ))
}

/// Errors that a clean check of the pool has settled.
fn disk_errors(
    pool: &str,
    found: &serde_json::Value,
) -> Option<(NotificationLevel, String, String)> {
    let worn = disks_named(found, "repaired", &damaged_again);
    let repaired = disks_named(found, "repaired", &|_| true);
    let failed = disks_named(found, "failed", &|_| true);
    let folders: Vec<_> = found["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str())
        .collect();
    let (title, body) = if let Some(files) = unchecked_files(found) {
        (
            format!("A disk in Smart Pool {pool} didn't save a change"),
            format!(
                "These files have no checksums, so the check can't tell whether both copies are the same: {files}. Look at them, and check the cable of {}.",
                failed.join(", ")
            ),
        )
    } else if !worn.is_empty() {
        (
            format!("A disk in Smart Pool {pool} keeps returning damaged data"),
            format!(
                "The check repaired it again and no files were lost. Replace this disk: {}.",
                worn.join(", ")
            ),
        )
    } else if !repaired.is_empty() {
        (
            format!("A disk in Smart Pool {pool} returned damaged data"),
            format!(
                "The check repaired it from the other disks, and no files were lost. If this happens again, replace the disk: {}.",
                repaired.join(", ")
            ),
        )
    } else if !failed.is_empty() {
        (
            format!("A disk in Smart Pool {pool} had read or write errors"),
            format!(
                "All files are complete. Check the cable of {}, then start a check. If the errors come back, replace the disk.",
                failed.join(", ")
            ),
        )
    } else if !folders.is_empty() {
        (
            format!("Disk errors in Smart Pool {pool}"),
            format!(
                "{} had errors on one of its disks. The check found nothing wrong. If this happens again, check the cables of the disks.",
                folders.join(", ")
            ),
        )
    } else {
        return None;
    };
    Some((NotificationLevel::Warning, title, body))
}

#[test]
fn a_disk_with_repeated_damage_should_be_replaced() {
    let title = |key: &str, damaged: &[u64]| {
        let history: Vec<_> = damaged
            .iter()
            .map(|n| serde_json::json!({"damaged": n}))
            .collect();
        let disk = serde_json::json!({"serial": "S1", "history": history});
        disk_errors("tank", &serde_json::json!({key: [disk]})).map(|(_, title, _)| title)
    };
    assert!(
        title("repaired", &[3])
            .unwrap()
            .ends_with("returned damaged data")
    );
    assert!(
        title("repaired", &[3, 0])
            .unwrap()
            .ends_with("returned damaged data")
    );
    assert!(
        title("repaired", &[3, 1])
            .unwrap()
            .contains("keeps returning")
    );
    assert!(
        title("failed", &[0])
            .unwrap()
            .contains("read or write errors")
    );
    assert!(title("other", &[]).is_none());
}

pub fn assess_smart_pool_with_name(
    pool: &serde_json::Value,
    known_name: Option<&str>,
) -> Option<SmartPoolAssessment> {
    Some(assess(pool, known_name)?.settle(std::time::Instant::now()))
}

fn assess(pool: &serde_json::Value, known_name: Option<&str>) -> Option<SmartPoolAssessment> {
    let record_state = pool["recordState"].as_str();
    if matches!(record_state, Some("destroyed" | "uncommitted" | "adopting")) {
        return None;
    }
    let inv = &pool["inventory"];
    let key = pool["pool"]
        .as_str()
        .or_else(|| inv["name"].as_str())?
        .to_owned();
    let name = inv["name"]
        .as_str()
        .or_else(|| pool["decision"]["poolName"].as_str())
        .or_else(|| pool["job"]["name"].as_str())
        .or(known_name)
        .unwrap_or(&key)
        .to_owned();

    let mirrors = inv["fastMirrorStatus"].as_array().into_iter().flatten();
    let parity_sets = inv["paritySetStatus"].as_array().into_iter().flatten();
    let caches = inv["cacheStatus"].as_array().into_iter().flatten();

    let rebuilding = if inv.is_object()
        && !matches!(
            record_state,
            Some("locked" | "fenced" | "needsReplay" | "needsDecision")
        ) {
        Some(
            mirrors.clone().any(|m| m["rebuilding"] == true)
                || parity_sets.clone().any(|p| p["rebuilding"] == true)
                || inv["activeExpandJob"].is_object(),
        )
    } else {
        None
    };

    let closed = inv["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| matches!(f["editingHold"].as_str(), Some("checking" | "reopening")));
    let verifying = pool["rebuild"]["unattended"] == true && pool["rebuild"]["stage"] == "check";
    let checking = verifying || parity_sets.clone().any(|p| p["paused"] == "checking");
    let unclean = parity_sets.clone().any(|p| p["paused"] == "uncleanStop");
    // md goes idle between copies and before the final scrubs. Keep the
    // notification open until the job is gone and the folders are back.
    let rebuilding = rebuilding.filter(|active| {
        *active
            || (!pool["rebuild"].is_object()
                && !checking
                && !closed
                && !parity_sets.clone().any(|p| p["writable"] == false)
                && !inv["folders"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|f| f["canEdit"] == false))
    });

    let problem = match record_state {
        Some("needsDecision") => {
            let detail = format_missing_members(&pool["decision"]);
            Some((
                NotificationLevel::Error,
                format!("Smart Pool {name} needs attention: access paused"),
                format!(
                    "{detail}Access to {name} is paused to protect your data. Reconnect the missing disks or open Pools to review and recover."
                ),
            ))
        }
        Some("fenced" | "needsReplay") => Some((
            NotificationLevel::Error,
            format!("Smart Pool {name} needs recovery"),
            format!(
                "Access to {name} is paused until recovery finishes. Open Pools to resume or review the pending storage job."
            ),
        )),
        Some("locked") => Some((
            NotificationLevel::Warning,
            format!("Smart Pool {name} is locked"),
            format!("The encrypted disks in {name} are locked. Open Pools to unlock it."),
        )),
        _ if inv["deviceChange"].is_object() => {
            let text = |key: &str| pool["recovery"][key].as_str().unwrap_or_default();
            let body = format!("{} {}", text("reason"), text("prerequisite"));
            Some(if inv["deviceChange"]["problem"].is_null() {
                (
                    NotificationLevel::Warning,
                    format!("The disks of Smart Pool {name} are being changed"),
                    body,
                )
            } else {
                (
                    NotificationLevel::Error,
                    format!("The disk change in Smart Pool {name} has stopped"),
                    body,
                )
            })
        }
        _ if verifying => Some((
            NotificationLevel::Warning,
            format!("Checking the disks and files in Smart Pool {name}"),
            "The check is still running. Open Pools to see which folders you can save to.".into(),
        )),
        _ if pool["reshape"].is_object() || pool["rebuild"]["changed"] == true => {
            let running =
                pool["reshape"]["running"] == true || pool["rebuild"]["unattended"] == true;
            let reason = pool["recovery"]["reason"].as_str().unwrap_or_default();
            Some(if running {
                (
                    NotificationLevel::Warning,
                    format!("The disks of Smart Pool {name} are being changed"),
                    format!("{reason} Open Pools to see how far it is."),
                )
            } else {
                (
                    NotificationLevel::Error,
                    format!("The disk change in Smart Pool {name} needs you"),
                    format!("{reason} Open Pools to continue."),
                )
            })
        }
        _ if pool["rebuild"].is_object() => {
            let text = |key: &str| pool["recovery"][key].as_str().unwrap_or_default();
            let running = pool["rebuild"]["unattended"] == true;
            Some((
                if running {
                    NotificationLevel::Warning
                } else {
                    NotificationLevel::Error
                },
                if running {
                    format!("A lost disk in Smart Pool {name} is being replaced")
                } else {
                    format!("The disk repair in Smart Pool {name} needs you")
                },
                if running {
                    "Open Pools to follow the repair and see which folders you can save to.".into()
                } else {
                    format!("{} Open Pools to continue.", text("reason"))
                },
            ))
        }
        _ => {
            let health = inv["health"].as_str().unwrap_or("ok");
            let parity_health = inv["parityHealth"].as_str().unwrap_or("ok");
            let fm_health = inv["fastMirrorHealth"].as_str().unwrap_or("ok");
            let cache_health = inv["cacheHealth"].as_str().unwrap_or("ok");
            // A check needs no new disk.
            let has_repair = pool["repair"].is_object() && pool["repair"]["action"] != "scrub";

            // A check closes a Fast mirror for a while.
            let fm_offline = !closed
                && (fm_health.eq_ignore_ascii_case("offline")
                    || (mirrors.clone()).any(|m| m["mounted"] == false && m["rereading"] != true));
            // The first copy to the SSD has both sides in place.
            let copying = |m: &serde_json::Value| {
                m["nextAction"] == "rebuilding" && m["missingSide"].is_null()
            };
            let fm_degraded = fm_health.eq_ignore_ascii_case("degraded")
                && !mirrors.clone().any(copying)
                || mirrors.clone().any(|m| {
                    m["degraded"] == true && !copying(m) || m["nextAction"] == "replace-side"
                });
            let parity_offline = parity_health.eq_ignore_ascii_case("offline")
                || parity_sets
                    .clone()
                    .any(|p| p["mounted"] == false && p["rereading"] != true);
            let parity_degraded = parity_health.eq_ignore_ascii_case("degraded")
                || parity_sets
                    .clone()
                    .any(|p| matches!(p["state"].as_str(), Some("dirtyDegraded")));
            let parity_frozen =
                (parity_health.eq_ignore_ascii_case("frozen") && !checking && !unclean)
                    || parity_sets.clone().any(|p| {
                        matches!(p["state"].as_str(), Some("frozen" | "initialising"))
                            || !matches!(p["paused"].as_str(), Some("checking" | "uncleanStop"))
                                && p["rereading"] != true
                                && (p["unresolvedScrub"] == true || p["writable"] == false)
                    });
            let cache_bad = !cache_health.eq_ignore_ascii_case("ok")
                || caches
                    .clone()
                    .any(|c| c["degraded"] == true || c["fenced"] == true || c["bypassed"] == true);

            let folders = |hold: &str| {
                let folders = inv["folders"].as_array().into_iter().flatten();
                let names = folders.filter(|f| f["editingHold"] == hold);
                names
                    .filter_map(|f| f["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let list = |v: &serde_json::Value| {
                let names = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str());
                names.collect::<Vec<_>>().join(", ")
            };
            let sentence = |text: &str, names: String| {
                if names.is_empty() {
                    names
                } else {
                    format!("{text}: {names}. ")
                }
            };
            let missing = list(&inv["disksMissing"]);
            let closed = sentence(
                "Can't be opened until the disk is back",
                folders("unreadable"),
            );
            let mirror_folders = |yes: fn(&serde_json::Value) -> bool| -> String {
                let ids: Vec<_> = (inv["fastMirrorStatus"].as_array().into_iter().flatten())
                    .filter(|fm| yes(fm))
                    .map(|fm| &fm["fsUuid"])
                    .collect();
                (inv["folders"].as_array().into_iter().flatten())
                    .filter(|f| ids.contains(&&f["area"]))
                    .filter_map(|f| f["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let exposed = sentence("Lost if another disk fails", list(&inv["exposed"]))
                + &sentence(
                    "Saved without a second copy",
                    mirror_folders(|fm| fm["savesOn"].is_string()),
                );
            if pool["decision"].is_object() {
                let detail = format_missing_members(&pool["decision"]);
                let waiting = &pool["decision"]["waiting"];
                let next = match waiting["for"].as_str() {
                    Some("pause") => {
                        "Folders that use it are read-only for a few minutes. Then the pool goes on without it by itself. If a program on the server still has a file open there, that happens once the file is closed. Fast mirror and double parity folders stay read-only until a new disk is in. Reconnect the disk or replace it in Pools.".to_owned()
                    }
                    Some("onlyCopy") => format!(
                        "It has the only copy of {}. Check its cable and power first. Folders that use it are read-only until it is back or you decide in Pools. The folders named here can stay closed if you continue without it.",
                        list(&waiting["folders"])
                    ),
                    Some("oneSsd") => format!(
                        "It is one of the two SSDs of the cache of {}, and the server can't tell whether the other one has the newest files. Connect it again. If that isn't possible, keep both SSDs and wait for an update that can go on with the other one.",
                        list(&waiting["folders"])
                    ),
                    Some("cutOff") => format!(
                        "The server stopped while files were being saved to {}. Check the disk's cable and power, so that all files can be checked. Continue without it in Pools only if it is broken: some files may then be damaged.",
                        list(&waiting["folders"])
                    ),
                    Some("older") => format!(
                        "It may hold newer files of {} than the disks that are here. Check its cable and power first. If you continue without it in Pools, you go on with the older files.",
                        list(&waiting["folders"])
                    ),
                    _ => "Folders that use it are read-only. Reconnect the disk, or open Pools to continue without it.".to_owned(),
                };
                let held = if waiting["for"] == "pause" {
                    String::new()
                } else {
                    sentence(" Can't be saved to until then", folders("diskMissing"))
                };
                let stopped = pool["stopped"].as_array().is_some_and(|s| !s.is_empty());
                let behind = list(&inv["disksBehind"]["disks"]);
                Some(if waiting["for"] == "onlyCopy" && !behind.is_empty() {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} stopped working"),
                        format!(
                            "{behind} stopped before the other disks, so some folders are closed. It has the only copy of {}. Copy those files somewhere else, then open Pools to continue without the disk.",
                            list(&waiting["folders"])
                        ),
                    )
                } else if waiting["for"] == "pause" && stopped {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} stopped working"),
                        format!(
                            "Folders that use it are read-only for a moment. Then {name} goes on without it by itself. {exposed}Replace it in Pools soon."
                        ),
                    )
                } else {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} is missing"),
                        format!("{detail}{closed}{exposed}{next}{}", held.trim_end()),
                    )
                })
            } else if !missing.is_empty() && health != "offline" && !parity_offline && !fm_offline {
                let held = sentence("Read-only until then", folders("needsRepair"));
                Some(if let Some(disk) = pool["repair"]["stopped"].as_str() {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} stopped working"),
                        format!(
                            "{disk} stopped working, so {name} goes on without it. {exposed}Replace it in Pools soon. {held}"
                        ),
                    )
                } else if pool["repair"]["unreliable"] == true {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} keeps disconnecting"),
                        format!(
                            "{missing} disconnected three times within an hour, so {name} goes on without it. {exposed}Check its cable and power, or replace it in Pools. {held}"
                        ),
                    )
                } else {
                    (
                        NotificationLevel::Error,
                        format!("A disk of {name} is missing"),
                        format!(
                            "Missing: {missing}. {exposed}Replace the disk in Pools soon. {held}"
                        ),
                    )
                })
            } else if let Some(reason) = inv["parityQuarantinedReason"].as_str() {
                Some((
                    NotificationLevel::Error,
                    format!("Some folders of {name} are closed"),
                    reason.to_owned(),
                ))
            } else if inv["opening"] == true {
                Some((
                    NotificationLevel::Warning,
                    format!("Smart Pool {name} is being opened"),
                    "A program on this server still uses its files. The server tries again by itself.".to_owned(),
                ))
            } else if let Some(warning) = caches
                .clone()
                .find(|c| c["failed"] == true)
                .and_then(|c| c["warning"].as_str())
            {
                Some((
                    NotificationLevel::Error,
                    format!("An SSD cache of {name} doesn't work"),
                    warning.to_owned(),
                ))
            } else if pool["repair"]["action"] == "discard-fast"
                && pool["repair"]["empty"] == true
                && pool["repair"]["unreadable"] != true
                && matches!(health, "offline" | "partlyLost")
                && inv["quarantined"] != true
                && !fm_offline
                && !parity_offline
                && !cache_bad
                && closed.is_empty()
                && inv["folders"]
                    .as_array()
                    .is_some_and(|folders| folders.iter().all(|f| f["editingHold"].is_null()))
            {
                Some((
                    NotificationLevel::Warning,
                    format!("An empty part of {name} is missing"),
                    "Open Pools to remove the empty part that was on the missing disk.".into(),
                ))
            } else if let Some(disks) = (mirrors.clone().map(|m| list(&m["unreadable"])))
                .find(|disks| !disks.is_empty())
                .filter(|_| !parity_offline)
            {
                let folders = mirror_folders(|fm| fm["unreadable"].is_array());
                Some((
                    NotificationLevel::Error,
                    format!("A disk of {name} can't be read"),
                    format!(
                        "{disks} can't be read, so these folders are closed: {folders}. Open Pools to see what to do."
                    ),
                ))
            } else if matches!(
                health,
                "offline" | "partlyLost" | "quarantined" | "needsDecision"
            ) || inv["quarantined"] == true
                || fm_offline
                || parity_offline
            {
                Some((
                    NotificationLevel::Error,
                    format!("Smart Pool {name} is unavailable"),
                    format!(
                        "One or more storage areas in {name} are offline or missing disks. Check disk connections and open Pools to recover."
                    ),
                ))
            } else if let Some(disks) = (inv["fastMirrorStatus"].as_array().into_iter().flatten())
                .map(|fm| list(&fm["stopped"]))
                .find(|disks| !disks.is_empty())
            {
                let folders = mirror_folders(|fm| fm["stopped"].is_array());
                Some((
                    NotificationLevel::Error,
                    format!("A disk of {name} stopped working"),
                    format!(
                        "{disks} stopped working. Lost if another disk fails: {folders}. Replace it in Pools soon."
                    ),
                ))
            } else if let Some(disk) = mirrors.clone().find_map(|m| m["slowDisk"].as_str()) {
                Some((
                    NotificationLevel::Error,
                    format!("Disk {disk} answers too slowly, replace it"),
                    format!(
                        "Folders in {name} go on without this disk. Open Pools to replace it before another disk fails."
                    ),
                ))
            } else if health.eq_ignore_ascii_case("degraded")
                || inv["degraded"] == true
                || has_repair
                || fm_degraded
                || parity_degraded
            {
                Some((
                    NotificationLevel::Error,
                    format!("Smart Pool {name} is degraded"),
                    format!(
                        "A disk in {name} is missing or needs replacement. Open Pools to replace it before another disk fails."
                    ),
                ))
            } else if let names = mirror_folders(|fm| fm["unchecked"] == true)
                && !names.is_empty()
            {
                Some((
                    NotificationLevel::Warning,
                    format!("Check smart pool {name}"),
                    format!(
                        "Files in {names} were saved without a second copy before the new disk came. Check the pool in Pools to be sure that both copies are the same."
                    ),
                ))
            } else if let Some(folder) = inv["folders"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|f| f["editingHold"] == "checkFailed")
            {
                let folder = folder["name"].as_str().unwrap_or("A folder");
                Some((
                    NotificationLevel::Error,
                    format!("{folder} on {name} is read-only"),
                    format!(
                        "The disks of {folder} had a problem, so nobody can change files there for now. Until the disks are checked, the newest files can look missing or older, and some files may not open. Go to Pools to check them."
                    ),
                ))
            } else if !folders("openFailed").is_empty() {
                Some((
                    NotificationLevel::Warning,
                    format!("Some folders on {name} are read-only"),
                    format!(
                        "Could not open these folders for saving: {}. See Pools for details.",
                        folders("openFailed")
                    ),
                ))
            } else if health.eq_ignore_ascii_case("frozen")
                || inv["frozen"] == true
                || parity_frozen
            {
                Some(frozen(&name))
            } else if cache_bad {
                let what: Vec<&str> = caches.filter_map(|c| c["warning"].as_str()).collect();
                Some((
                    NotificationLevel::Error,
                    format!("An SSD cache of {name} needs attention"),
                    format!("{} Open Pools for more.", what.join(" "))
                        .trim_start()
                        .to_owned(),
                ))
            } else if let Some(problem) = pool["checkFindings"]["problem"].as_str() {
                Some((
                    NotificationLevel::Error,
                    format!("The check of Smart Pool {name} did not pass"),
                    format!("{problem}. Open Pools to see the affected folders."),
                ))
            } else if let spares = list(&inv["sparesMissing"])
                && !spares.is_empty()
            {
                Some((
                    NotificationLevel::Warning,
                    format!("An unused disk of {name} is missing"),
                    format!(
                        "Missing: {spares}. It held no files, so all folders work as before. Check its cable, or add another disk in Pools."
                    ),
                ))
            } else {
                damaged_files(&name, &pool["findings"], &pool["checkFindings"])
                    .or_else(|| disk_errors(&name, &pool["checkFindings"]))
            }
        }
    };

    let disk_missing = problem
        .as_ref()
        .is_some_and(|(_, title, _)| title.starts_with("A disk of "));
    Some(SmartPoolAssessment {
        key,
        name,
        settling: unclean && problem.is_none(),
        problem,
        rebuilding,
        checking: checking || unclean || closed,
        disk_missing,
    })
}

/// Names a disk as people know it. The device name only stands in when a disk
/// reports no serial number, so that equal disks can still be told apart.
pub fn disk_label(model: &str, serial: &str, name: &str, id: &str) -> String {
    let model = model.trim();
    let serial = serial.trim();
    let name = name.trim();
    match (model.is_empty(), serial.is_empty()) {
        (false, false) => format!("{model} · {serial}"),
        (false, true) if name.is_empty() => model.to_owned(),
        (false, true) => format!("{model} ({name})"),
        (true, false) => serial.to_owned(),
        (true, true) if name.is_empty() => id.to_owned(),
        (true, true) => name.to_owned(),
    }
}

/// Compares each disk and Smart Pool with the health last recorded and notifies
/// about changes worth acting on. A disk seen for the first time is recorded
/// quietly unless it already needs attention.
pub async fn check_disks(state: &AppState) -> Result<()> {
    check_disks_health(state, true).await
}

async fn check_disks_health(state: &AppState, record_temp_history: bool) -> Result<()> {
    let disks = fetch_disks(state).await?;
    if record_temp_history {
        crate::history::temperatures(state, &disks).await;
    }
    check_temperatures(state, &disks).await;
    let inventory = state.system.query("smart-pool-status").await.ok();
    let mut glances = Vec::new();
    let busy = inventory
        .as_ref()
        .is_some_and(|answer| answer["busy"] == true);
    let inventory = inventory.filter(|_| !busy);
    if let Some(pools) = inventory.as_ref().and_then(|v| v["pools"].as_array()) {
        for pool in pools {
            if pool["recordState"].as_str() == Some("destroyed") {
                if let Some(id) = pool["pool"].as_str() {
                    for of in ["smart", "rebuild:smart", "snapshots"] {
                        let _ = crate::inbox::forget(state, format!("{of}:{id}")).await;
                    }
                }
                continue;
            }
            let pool_id = pool["pool"].as_str();
            let reported_name = pool["inventory"]["name"]
                .as_str()
                .or_else(|| pool["decision"]["poolName"].as_str())
                .or_else(|| pool["job"]["name"].as_str());
            let known_name = if let Some(id) = pool_id {
                let name_key = format!("smart_pool_name:{id}");
                if let Some(name) = reported_name {
                    let k = name_key.clone();
                    let n = name.to_owned();
                    let _ = state
                        .store
                        .run(move |conn| store::set_setting(conn, &k, Some(&n)))
                        .await;
                    Some(name.to_owned())
                } else {
                    state
                        .store
                        .run(move |conn| store::setting(conn, &name_key))
                        .await
                        .ok()
                        .flatten()
                }
            } else {
                None
            };
            let Some(assessment) = assess_smart_pool_with_name(pool, known_name.as_deref()) else {
                continue;
            };
            glances.push(smart_glance(pool, &assessment));
            let health_key = format!("smart:{}", assessment.key);
            let rebuild_key = format!("rebuild:smart:{}", assessment.key);
            if assessment.name != assessment.key {
                crate::inbox::migrate_condition(
                    state,
                    &format!("smart:{}", assessment.name),
                    &health_key,
                )
                .await?;
                crate::inbox::migrate_condition(
                    state,
                    &format!("rebuild:smart:{}", assessment.name),
                    &rebuild_key,
                )
                .await?;
            }
            if let Some((level, title, body)) = assessment.problem {
                // A restart is a good moment to say again that a disk is missing.
                static TOLD: std::sync::Mutex<BTreeSet<String>> =
                    std::sync::Mutex::new(BTreeSet::new());
                if assessment.disk_missing
                    && TOLD
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(health_key.clone())
                {
                    condition(state, "pools", &health_key, level, title, body).await?;
                } else {
                    reconcile_condition(state, "pools", &health_key, level, title, body).await?;
                }
            } else if !assessment.checking {
                resolve_condition(
                    state,
                    "pools",
                    &health_key,
                    format!("Smart Pool {} is healthy again", assessment.name),
                    format!(
                        "All disks and storage areas in {} are working normally.",
                        assessment.name
                    ),
                )
                .await?;
            }
            match assessment.rebuilding {
                Some(true) => {
                    reconcile_condition(
                        state,
                        "pools",
                        &rebuild_key,
                        NotificationLevel::Info,
                        format!("Smart Pool {} rebuild started", assessment.name),
                        format!(
                            "Redundancy is being rebuilt on {}. Open Pools to follow progress.",
                            assessment.name
                        ),
                    )
                    .await?;
                }
                Some(false) => {
                    resolve_condition(
                        state,
                        "pools",
                        &rebuild_key,
                        format!("Smart Pool {} rebuild finished", assessment.name),
                        format!("Redundancy rebuild on {} has completed.", assessment.name),
                    )
                    .await?;
                }
                None => {}
            }
        }
    }

    let storage_overview = state.system.query("storage").await.ok();
    if let Some(overview) = storage_overview
        .as_ref()
        .and_then(|v| serde_json::from_value::<StorageOverview>(v.clone()).ok())
    {
        glances.extend(overview.pools.iter().map(classic_glance));
    }
    if !busy {
        publish_pools(state, glances);
    }
    if let Some(pools) = storage_overview
        .as_ref()
        .and_then(|v| v["pools"].as_array())
    {
        for pool in pools {
            let Some(name) = pool["name"].as_str() else {
                continue;
            };
            let size = pool["sizeBytes"].as_u64().unwrap_or(0);
            let used = pool["usedBytes"].as_u64().unwrap_or(0);
            let largest = pool["datasets"].as_array().and_then(|ds| {
                ds.iter()
                    .filter_map(|d| {
                        let n = d["name"].as_str()?;
                        let u = d["usedBytes"].as_u64().unwrap_or(0);
                        (u > 0).then(|| (u, n.split('/').next_back().unwrap_or(n)))
                    })
                    .max_by_key(|(u, _)| *u)
                    .map(|(_, n)| n)
            });
            check_pool_space(state, name, used, size, largest).await?;
        }
    }
    if let Some(smart_pools) = inventory.as_ref().and_then(|v| v["pools"].as_array()) {
        for pool in smart_pools {
            let name = pool["inventory"]["name"]
                .as_str()
                .or_else(|| pool["pool"].as_str());
            let Some(name) = name else {
                continue;
            };
            let size = pool["space"]["sizeBytes"].as_u64().unwrap_or(0);
            let used = pool["space"]["usedBytes"].as_u64().unwrap_or(0);
            check_pool_space(state, name, used, size, None).await?;
            for folder in pool["inventory"]["folders"]
                .as_array()
                .into_iter()
                .flatten()
            {
                report_trimmed_snapshots(state, folder).await?;
                report_full(state, folder).await?;
            }
            report_stuck_snapshots(state, pool).await?;
            report_stray_files(state, name, &pool["strayFiles"]).await?;
        }
    }
    let (pool_member_ids, pools_known) = pool_disks(inventory.as_ref(), storage_overview.as_ref());

    let mut present_ids = std::collections::HashSet::with_capacity(disks.len());
    for disk in disks {
        present_ids.insert(disk.id.clone());
        let label = disk_label(&disk.model, &disk.serial, &disk.name, &disk.id);
        let expect_key = format!("disk_expect:{}", disk.id);
        let opted_in = state
            .store
            .run(move |conn| store::setting(conn, &expect_key))
            .await?
            .as_deref()
            == Some("1");
        let in_pool = pool_member_ids.contains(&disk.id);
        let seen_key = format!("disk_seen:{}", disk.id);
        if in_pool || opted_in {
            let source = if opted_in { "manual" } else { "pool" };
            let seen_val = serde_json::json!({
                "name": disk.name,
                "model": disk.model,
                "serial": disk.serial,
                "source": source,
            })
            .to_string();
            let seen_lookup = seen_key.clone();
            let prev_seen = state
                .store
                .run(move |conn| store::setting(conn, &seen_lookup))
                .await?;
            if prev_seen.as_deref() != Some(seen_val.as_str()) {
                let k = seen_key.clone();
                let v = seen_val.clone();
                state
                    .store
                    .run(move |conn| store::set_setting(conn, &k, Some(&v)))
                    .await?;
            }
        } else if pools_known {
            let k = seen_key.clone();
            state
                .store
                .run(move |conn| store::set_setting(conn, &k, None))
                .await?;
        }
        resolve_condition(
            state,
            "disks",
            &format!("disk-missing:{}", disk.id),
            format!("Disk {label} is connected again"),
            format!("Disk {label} has reconnected to the server."),
        )
        .await?;

        // A disk spun down since the service started has no report yet.
        if disk.asleep && disk.health == DiskHealth::Unknown {
            continue;
        }
        let owner = inventory.as_ref().and_then(|v| cache_owner(v, &disk.id));
        let (id, health, notes) = (
            disk.id.clone(),
            health_name(disk.health),
            disk.health_notes.join("; "),
        );
        // Ownership is optional display context. Only raw SMART readings
        // belong in the per-device comparison and persisted snapshot.
        let lookup = id.clone();
        let previous = state
            .store
            .run(move |conn| store::disk_health(conn, &lookup))
            .await?;
        let changed = previous.as_ref().map(|(h, n)| (h.as_str(), n.as_str()))
            != Some((health, notes.as_str()));
        let disk_key = format!("disk:{id}");
        if !changed {
            if matches!(disk.health, DiskHealth::Failing | DiskHealth::Attention) {
                let active = crate::inbox::active_state(state, &disk_key).await?;
                let needs_alert = match active {
                    None => true,
                    Some((_, _, _, last_updated)) => {
                        let dispatched = last_dispatched(state, &disk_key)
                            .await?
                            .unwrap_or(last_updated);
                        state.now().saturating_sub(dispatched) >= STORAGE_REALERT_INTERVAL
                    }
                };
                if !needs_alert {
                    continue;
                }
            } else {
                continue;
            }
        }
        let message = match disk.health {
            DiskHealth::Failing | DiskHealth::Attention if owner.is_some() => {
                let (level, reason) = if disk.health == DiskHealth::Failing {
                    (NotificationLevel::Error, "is failing")
                } else {
                    (NotificationLevel::Warning, "needs attention")
                };
                Some((
                    level,
                    format!("Cache SSD {label} {reason}"),
                    format!(
                        "{}. {notes}. Back up the pool and replace the cache leg while it remains readable. Keep the SSD connected until it is separately retired from the pool.",
                        owner.as_deref().unwrap_or_default()
                    ),
                ))
            }
            DiskHealth::Failing => Some((
                NotificationLevel::Error,
                format!("Disk {label} is failing"),
                format!(
                    "{}. Copy important data off this disk and replace it.",
                    notes
                ),
            )),
            DiskHealth::Attention => Some((
                NotificationLevel::Warning,
                format!("Disk {label} needs attention"),
                format!(
                    "{}. Your data is still readable: back up and plan a replacement.",
                    notes
                ),
            )),
            DiskHealth::Good
                if previous
                    .as_ref()
                    .is_some_and(|(h, _)| h != "good" && h != "unknown") =>
            {
                Some((
                    NotificationLevel::Success,
                    format!("Disk {label} is healthy again"),
                    "SMART no longer reports a problem.".to_owned(),
                ))
            }
            _ => None,
        };
        if let Some((level, title, body)) = message {
            if matches!(disk.health, DiskHealth::Failing | DiskHealth::Attention) {
                reconcile_condition(state, "disks", &disk_key, level, title, body).await?;
            } else {
                condition(state, "disks", &disk_key, level, title, body).await?;
            }
        }
        if changed {
            let (h, n) = (health.to_owned(), notes.clone());
            state
                .store
                .run(move |conn| store::set_disk_health(conn, &id, &h, &n))
                .await?;
        }
    }

    // Detect expected disks that have disappeared from the server, retiring
    // replaced pool members whose IDs are no longer in any pool.
    let known: Vec<(String, String)> = state
        .store
        .run(|conn| {
            let mut stmt =
                conn.prepare("SELECT key, value FROM settings WHERE key GLOB 'disk_seen:*'")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    for (key, value) in known {
        let Some(disk_id) = key.strip_prefix("disk_seen:") else {
            continue;
        };
        if present_ids.contains(disk_id) {
            continue;
        }
        let meta: serde_json::Value = serde_json::from_str(&value).unwrap_or_default();
        let expect_lookup = format!("disk_expect:{disk_id}");
        let opted_in = state
            .store
            .run(move |conn| store::setting(conn, &expect_lookup))
            .await?
            .as_deref()
            == Some("1");
        let is_manual = opted_in || meta["source"].as_str() == Some("manual");
        if !is_manual && pools_known && !pool_member_ids.contains(disk_id) {
            let retired_key = key.clone();
            state
                .store
                .run(move |conn| store::set_setting(conn, &retired_key, None))
                .await?;
            crate::inbox::clear(state, format!("disk-missing:{disk_id}")).await?;
            continue;
        }
        let label = disk_label(
            meta["model"].as_str().unwrap_or_default(),
            meta["serial"].as_str().unwrap_or_default(),
            meta["name"].as_str().unwrap_or_default(),
            disk_id,
        );
        reconcile_condition(
            state,
            "disks",
            &format!("disk-missing:{disk_id}"),
            NotificationLevel::Error,
            format!("Disk {label} was disconnected"),
            format!(
                "Disk {label} is no longer detected by the server. Check the cable and drive bay, or open Pools to replace it if it failed."
            ),
        )
        .await?;
    }

    Ok(())
}

/// What to say when a pool's health changes from `previous` (`None` the
/// first time it is seen). `missing` of its disks are not connected.
pub fn pool_health_message(
    previous: Option<&str>,
    pool: &Pool,
    missing: usize,
) -> Option<(NotificationLevel, String, String)> {
    let name = &pool.name;
    let was_bad = previous.is_some_and(|p| p != "online");
    if pool.kind == PoolKind::Zfs && pool.older.is_some() {
        // Open read-only, somebody has seen it already.
        return (pool.health == "unavailable").then(|| (
            NotificationLevel::Error,
            format!("Pool {name} is closed"),
            "The connected copy may be an older one. Newer files may be on a disk that is missing or can't be read. Open Pools to see what to do.".into(),
        ));
    }
    match pool.health.as_str() {
        "online" if was_bad => Some((
            NotificationLevel::Success,
            format!("Pool {name} is healthy again"),
            "All of its disks are working normally.".into(),
        )),
        "online" => None,
        "locked" => Some((
            NotificationLevel::Warning,
            format!("Pool {name} is locked"),
            "Its disks are encrypted. Unlock it on the Pools page with the passphrase.".into(),
        )),
        "degraded"
            if match pool.kind {
                PoolKind::Btrfs => pool.older.is_some(),
                _ => {
                    missing > 0
                        && matches!(
                            pool.second_copy,
                            Some(SecondCopy::Updating | SecondCopy::Failed)
                        )
                }
            } =>
        {
            let (which, any, them) = if missing == 1 {
                ("1 disk is missing".to_owned(), "it", "it")
            } else {
                (format!("{missing} disks are missing"), "one of them", "them")
            };
            Some((
                NotificationLevel::Error,
                format!("Pool {name} is degraded"),
                format!(
                    "{which}, and newer files may be on {any}. Connect {them} if you still have {them}. Replace a disk only if it is lost or broken: everything saved only on it is then given up."
                ),
            ))
        }
        "degraded" if pool.second_copy.is_some() => pool.second_copy.map(second_copy_message(name)),
        "degraded" if pool.kind == PoolKind::Array && pool.replace_interrupted => Some((
            NotificationLevel::Error,
            format!("Replacing a disk of pool {name} was interrupted"),
            if matches!(pool.replaceable.as_slice(), [disk] if pool.parity.as_ref().and_then(|p| p.disk.as_ref()) == Some(disk)) {
                "Parity is out of date. Start Replace again on the Pools page.".into()
            } else {
                "Some files are not back yet, and the pool stays closed until they are. Start Replace again on the Pools page.".into()
            },
        )),
        "degraded" if pool.kind == PoolKind::Array => Some((
            NotificationLevel::Error,
            format!("A disk of pool {name} is missing"),
            "Open shared folders show only the files on the other disks. Stop sync programs, or they may delete their copies of the others. Connect the disk again and restart the server.".into(),
        )),
        // Without a disk, a btrfs mirror doesn't open by itself.
        "degraded"
            if pool.kind == PoolKind::Btrfs && pool.size_bytes == 0 && pool.older.is_none() => Some((
            NotificationLevel::Error,
            format!("Pool {name} is closed"),
            "A disk is missing, so its files can't be reached. Connect the disk again, or open Pools to see how to go on without it.".into(),
        )),
        "degraded" if pool.replaceable.is_empty() => Some((
            NotificationLevel::Error,
            format!("Pool {name} is degraded"),
            "A disk is missing or failing. Check the Pools page and inspect the disks.".into(),
        )),
        "degraded" if missing == 0 && check_needed(pool) => Some((
            NotificationLevel::Warning,
            format!("Pool {name} needs a full check"),
            "One of its disks was away or returned errors before, so it may not hold a good copy of everything. Open Pools and choose Check now. Keep all disks connected."
                .into(),
        )),
        "degraded" => {
            let count = pool.replaceable.len();
            let which = if count == 1 {
                "1 disk is missing or failing".to_owned()
            } else {
                format!("{count} disks are missing or failing")
            };
            Some((
                NotificationLevel::Error,
                format!("Pool {name} is degraded"),
                format!(
                    "{which}. Replace it on the Pools page before another disk fails; nothing is lost yet."
                ),
            ))
        }
        "suspended" => Some((
            NotificationLevel::Error,
            format!("Pool {name} has stopped"),
            "Its disks were gone while files were being saved. Files saved before are still on the disks. Connect the disks and restart the server. If the restart hangs, hold the power button.".into(),
        )),
        other => Some((
            NotificationLevel::Error,
            format!("Pool {name} is {other}"),
            "Its files cannot be reached right now. Check the disk connections and open Pools to inspect or repair it."
                .into(),
        )),
    }
}

/// Whether only a clean full check is left to show that a mirror is healthy.
fn check_needed(pool: &Pool) -> bool {
    let failed = |c: &PoolCheck| c.last_result.as_deref() == Some("failed");
    pool.kind == PoolKind::Btrfs
        && pool.lock_reason.is_none()
        && pool.unproven_disk.as_slice() == pool.replaceable
        && !pool.checks.iter().any(failed)
}

fn second_copy_message(
    name: &str,
) -> impl FnOnce(SecondCopy) -> (NotificationLevel, String, String) {
    move |state| {
        match state {
        SecondCopy::Checking => (
            NotificationLevel::Warning,
            format!("Pool {name} is being repaired"),
            "One disk was away or the power failed. The newer disk is being read completely before the other one is brought up to date. Your files stay available. Keep all disks connected.".into(),
        ),
        SecondCopy::Damaged => (
            NotificationLevel::Error,
            format!("Pool {name} has damaged files"),
            "The disk that stayed connected has errors. The disk that was away was not changed and may still hold good copies. Open Pools to see what to do.".into(),
        ),
        SecondCopy::Changed => (
            NotificationLevel::Error,
            format!("Pool {name} doesn't use one of its disks"),
            "A disk that was away has changes of its own. Nothing on it was deleted. Don't restart the server before you have opened Pools to see what to do.".into(),
        ),
        SecondCopy::Updating => (
            NotificationLevel::Warning,
            format!("Pool {name} is being repaired"),
            "A disk is being brought up to date. Until that is done, there is only one good copy of some files. Keep all disks connected.".into(),
        ),
        SecondCopy::Failed => (
            NotificationLevel::Error,
            format!("Pool {name} could not be repaired"),
            "The check found errors it could not correct, or could not finish, so some files may have only one good copy. Open Pools to see what to do.".into(),
        ),
    }
    }
}

/// What to say about a check that finished, unless it went well.
pub fn check_message(pool: &str, check: &PoolCheck) -> Option<(NotificationLevel, String, String)> {
    let what = match check.kind.as_str() {
        "sync" => "Parity update",
        _ => "Scrub",
    };
    let detail = if check.detail.is_empty() {
        String::new()
    } else {
        format!(
            " {}.",
            check
                .detail
                .lines()
                .last()
                .unwrap_or_default()
                .trim_end_matches('.')
        )
    };
    match check.last_result.as_deref()? {
        "failed" => Some((
            NotificationLevel::Error,
            format!("{what} of {pool} failed"),
            format!("{}{detail}", "Check the pool's disks on the Pools page.")
                .trim()
                .to_owned(),
        )),
        "repaired" => Some((
            NotificationLevel::Warning,
            format!("{what} of {pool} repaired damaged data"),
            format!("The data is intact again.{detail} A disk may be starting to fail.")
                .trim()
                .to_owned(),
        )),
        _ => None,
    }
}

/// Notifies about pools whose health changed, unresolved degraded pools,
/// rebuild start/finish, and checks that finished badly since the last look.
pub async fn check_pools(state: &AppState) -> Result<()> {
    let answer = state.system.query("storage").await?;
    let overview: StorageOverview = serde_json::from_value(answer).map_err(Error::internal)?;
    if let Some(missing) = &overview.not_started {
        let stamp = missing.at.to_string();
        let seen = state
            .store
            .run(|conn| store::setting(conn, "not-started"))
            .await?;
        if seen.as_ref() != Some(&stamp) {
            notify_about(
                state,
                "apps",
                NotificationLevel::Warning,
                format!("Not started: {}", missing.names.join(", ")),
                "Their pool is open again. Start them yourself, or check their logs.".into(),
            )
            .await?;
            state
                .store
                .run(move |conn| store::set_setting(conn, "not-started", Some(&stamp)))
                .await?;
        }
    }
    for pool in &overview.pools {
        let key = format!("pool:{}", pool.name);
        let lookup = key.clone();
        let previous = state
            .store
            .run(move |conn| store::disk_health(conn, &lookup))
            .await?;
        let previous_health = previous.as_ref().map(|(h, _)| h.as_str());
        let connected = |id: &String| overview.disks.iter().any(|d| d.disk.id == *id);
        let missing = pool.disks.iter().filter(|id| !connected(id)).count();
        // ZFS calls a pool online while a disk is still being brought up to
        // date.
        let resilvering = pool.health == "online"
            && pool
                .activity
                .as_ref()
                .is_some_and(|a| a.starts_with("resilver"));
        if resilvering {
            // Said once it is over.
        } else if pool.health == "online" {
            let resolved = resolve_condition(
                state,
                "pools",
                &key,
                format!("Pool {} is healthy again", pool.name),
                "All of its disks are working normally.".into(),
            )
            .await?;
            if !resolved
                && previous_health.is_some_and(|p| p != "online")
                && let Some((level, title, body)) =
                    pool_health_message(previous_health, pool, missing)
            {
                condition(state, "pools", &key, level, title, body).await?;
            }
        } else if let Some((level, title, body)) =
            pool_health_message(previous_health, pool, missing)
        {
            reconcile_condition(state, "pools", &key, level, title, body).await?;
        }
        if !resilvering && previous_health != Some(pool.health.as_str()) {
            let health = pool.health.clone();
            let k = key.clone();
            state
                .store
                .run(move |conn| store::set_disk_health(conn, &k, &health, ""))
                .await?;
        }
        let rebuild_key = format!("rebuild:{}", pool.name);
        if pool.activity.is_some() && pool.second_copy.is_none() {
            reconcile_condition(
                state,
                "pools",
                &rebuild_key,
                NotificationLevel::Info,
                format!("Pool {} rebuild started", pool.name),
                format!(
                    "Pool {} is rebuilding. Open Pools to follow progress.",
                    pool.name
                ),
            )
            .await?;
        } else if pool.health == "degraded" || !pool.replaceable.is_empty() {
            // It stopped without giving the pool its second copy back.
            crate::inbox::clear(state, rebuild_key).await?;
        } else if pool.health == "online" {
            resolve_condition(
                state,
                "pools",
                &rebuild_key,
                format!("Pool {} rebuild finished", pool.name),
                format!("Pool {} has finished rebuilding.", pool.name),
            )
            .await?;
        }
        for check in &pool.checks {
            let Some(finished) = check.last_finished else {
                continue;
            };
            let key = format!("check:{}/{}", pool.name, check.kind);
            let lookup = key.clone();
            let seen = state
                .store
                .run(move |conn| store::disk_health(conn, &lookup))
                .await?;
            let stamp = finished.to_string();
            let is_new = !seen.as_ref().is_some_and(|(at, _)| *at == stamp);
            if let Some((level, title, body)) = check_message(&pool.name, check) {
                if is_new {
                    condition(state, "checks", &key, level, title, body).await?;
                } else {
                    reconcile_condition(state, "checks", &key, level, title, body).await?;
                }
            } else if is_new {
                let what = match check.kind.as_str() {
                    "sync" => "Parity update",
                    _ => "Scrub",
                };
                let resolved = resolve_condition(
                    state,
                    "checks",
                    &key,
                    format!("{what} of {} succeeded", pool.name),
                    format!(
                        "The latest {} on {} completed with no errors.",
                        what.to_lowercase(),
                        pool.name
                    ),
                )
                .await?;
                if !resolved {
                    crate::inbox::clear(state, key.clone()).await?;
                }
            }
            if is_new {
                let result = check.last_result.clone().unwrap_or_default();
                state
                    .store
                    .run(move |conn| store::set_disk_health(conn, &key, &stamp, &result))
                    .await?;
            }
        }
    }
    forget_deleted_pools(state, &overview).await
}

/// Takes back what was said about pools that were deleted since, so that a new
/// pool of the same name starts without it.
async fn forget_deleted_pools(state: &AppState, overview: &StorageOverview) -> Result<()> {
    let known = state
        .store
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT substr(disk_id, 6) FROM disk_health WHERE disk_id GLOB 'pool:*'",
            )?;
            let names = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(names.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    for name in known {
        if overview.pools.iter().any(|p| p.name == name) {
            continue;
        }
        let checks = ["scrub", "sync"].map(|kind| format!("check:{name}/{kind}"));
        let keys = ["pool", "rebuild", "pool-space"].map(|of| format!("{of}:{name}"));
        for key in keys.into_iter().chain(checks) {
            crate::inbox::forget(state, key.clone()).await?;
            state
                .store
                .run(
                    move |conn| Ok(conn.execute("DELETE FROM disk_health WHERE disk_id=?", [key])?),
                )
                .await?;
        }
        let space = format!("pool_space_level:{name}");
        state
            .store
            .run(move |conn| store::set_setting(conn, &space, None))
            .await?;
    }
    Ok(())
}

/// Samples /proc every [`STATS_INTERVAL`], checks storage health every
/// [`STORAGE_CHECK_INTERVAL`], and runs periodic disk history/maintenance
/// every [`DISK_CHECK_INTERVAL`] for as long as the service runs.
pub fn spawn_background(state: AppState) {
    crate::md_events::spawn(state.clone());
    crate::replication::spawn(state.clone());
    crate::alerts::spawn_summary(state.clone());
    spawn_ups_watch(state.clone());
    spawn_automation_watch(state.clone());
    crate::sensors::spawn(state.clone());
    // A finished burn-in is told within a minute.
    let burn_in_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            check_burn_ins(&burn_in_state).await;
            if let Err(e) = check_workloads(&burn_in_state).await {
                tracing::warn!(message=%e.message,"workload check failed");
            }
        }
    });
    let stats_state = state.clone();
    tokio::spawn(async move {
        let mut sampler = Sampler::default();
        let mut history = crate::history::Collector::default();
        let mut interval = tokio::time::interval(STATS_INTERVAL);
        loop {
            interval.tick().await;
            let reading = tokio::task::spawn_blocking(Reading::read).await;
            let Ok(reading) = reading else { continue };
            let stats = sampler.sample(&reading, std::time::Instant::now());
            *stats_state.latest_stats.lock().expect("stats lock") = Some(stats.clone());
            history.sample(&stats_state, &stats).await;
            let _ = stats_state.updates.send(Update::Stats(stats));
        }
    });
    let storage_state = state.clone();
    tokio::spawn(async move {
        // Let the root service start before the first storage health check.
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut interval = tokio::time::interval(STORAGE_CHECK_INTERVAL);
        loop {
            interval.tick().await;
            if let Err(e) = check_disks_health(&storage_state, false).await {
                tracing::warn!(message = %e.message, "disk health check failed");
            }
            if let Err(e) = check_pools(&storage_state).await {
                tracing::warn!(message = %e.message, "pool health check failed");
            }
        }
    });
    let shares_state = state.clone();
    tokio::spawn(async move {
        // Shares return as soon as the root service has checked the disks.
        let mut started = tokio::time::Instant::now();
        let mut service = None;
        let mut next = started;
        loop {
            let state = &shares_state;
            let now = state.system.started().await;
            if now.is_none() || now != service {
                started = tokio::time::Instant::now();
                next = started;
                service = now;
            }
            if service.is_none() || tokio::time::Instant::now() < next {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
            crate::accounts::finish_login_removals(state).await;
            let accounts = state
                .store
                .run(|db| {
                    Ok(store::accounts(db)?
                        .into_iter()
                        .filter(|r| !r.disabled && r.share_password_at.is_some())
                        .map(|r| (r.uid128, r.name))
                        .collect())
                })
                .await;
            let begun = tokio::time::Instant::now();
            let mut done = false;
            if let Ok(accounts) = accounts {
                let call = crate::system::Call::RefreshSmartShares { accounts };
                match state.system.call(call).await {
                    Ok(_) => done = true,
                    Err(e) => {
                        tracing::warn!(message=%e.message,"Smart share reconciliation failed");
                    }
                }
            }
            if done && started.elapsed() > Duration::from_secs(300) {
                next = tokio::time::Instant::now() + Duration::from_secs(60);
            }
            // Leaves the pools free for the page as long as this took.
            tokio::time::sleep(begun.elapsed().max(Duration::from_secs(5))).await;
        }
    });
    tokio::spawn(async move {
        // Let the root service start before the first maintenance round.
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut interval = tokio::time::interval(DISK_CHECK_INTERVAL);
        loop {
            interval.tick().await;
            // Retried every round until it has run once completely.
            crate::accounts::clear_legacy_share_logins(&state).await;
            if let Ok(disks) = fetch_disks(&state).await {
                crate::history::temperatures(&state, &disks).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::PoolLayout;

    #[tokio::test]
    async fn missing_workloads_resolve_only_after_their_inventory_succeeds() {
        use serde_json::json;
        let system = crate::system::FixedSystem::default().with(
            "apps",
            json!({
                "installed":[],"catalogue":[],"plainWebPorts":false
            }),
        );
        let state = AppState::for_tests(None).0.with_system(system.clone());
        for (event, key) in [("apps", "app:photos"), ("vms", "vm:storage")] {
            condition(
                &state,
                event,
                key,
                NotificationLevel::Error,
                "Failed".into(),
                String::new(),
            )
            .await
            .unwrap();
        }
        check_workloads(&state).await.unwrap();
        assert!(!crate::inbox::active(&state, "app:photos").await.unwrap());
        assert!(crate::inbox::active(&state, "vm:storage").await.unwrap());
        system.set("vms", json!({"kvm":true,"vms":[],"jobs":[]}));
        check_workloads(&state).await.unwrap();
        assert!(!crate::inbox::active(&state, "vm:storage").await.unwrap());
    }

    #[tokio::test]
    async fn backup_results_raise_once_and_recover_without_copying_job_errors() {
        let system = crate::system::FixedSystem::default().with(
            "app-backup",
            serde_json::json!({
                "photos":{"at":1,"action":"backup","status":"private error"}
            }),
        );
        let state = AppState::for_tests(None).0.with_system(system.clone());
        check_workloads(&state).await.unwrap();
        check_workloads(&state).await.unwrap();
        system.set(
            "app-backup",
            serde_json::json!({"photos":{"at":2,"action":"backup","status":"complete"}}),
        );
        check_workloads(&state).await.unwrap();
        state
            .store
            .run(|db| {
                let notes = store::notifications(db, 10)?;
                assert_eq!(notes.len(), 2);
                assert_eq!(notes[0].level, NotificationLevel::Success);
                assert_eq!(notes[1].level, NotificationLevel::Error);
                assert!(!notes[1].body.contains("private error"));
                assert!(
                    !db.prepare("SELECT 1 FROM notifications WHERE condition IS NOT NULL")?
                        .exists([])?
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn stuck_snapshots_are_reported_after_an_hour_and_cleared_when_they_go_on() {
        let (known, say) = snapshots_stuck(None, true, 1000);
        assert_eq!(say, None);
        let (known, say) = snapshots_stuck(Some(known), true, 4600);
        assert_eq!(say, Some(true));
        // A restart forgets the reason for a moment.
        let (known, say) = snapshots_stuck(Some(known), false, 4700);
        assert_eq!(say, None);
        let (known, say) = snapshots_stuck(Some(known), false, 5200);
        assert_eq!(say, Some(false));
        assert_eq!(snapshots_stuck(Some(known), true, 9000).1, None);
    }

    #[test]
    fn cache_alert_uses_current_member_identity() {
        let v = serde_json::json!({"pools":[{"inventory":{"name":"media","members":[
            {"disk":{"id":"ssd"},"records_guid":"new"},{"disk":{"id":"retired"},"records_guid":"old"}],
            "cacheAttachments":[{"homeId":"documents","cacheMembers":["new"]}]}}]});
        assert_eq!(
            cache_owner(&v, "ssd").as_deref(),
            Some("Cache SSD for media (home documents)")
        );
        assert_eq!(cache_owner(&v, "retired"), None);
        assert_eq!(cache_owner(&serde_json::Value::Null, "ssd"), None);
    }

    #[test]
    fn ups_changes_worth_telling() {
        let level = |b: &str, n: &str| ups_message(b, n, Some(80.0)).map(|m| m.0);
        assert_eq!(level("mains", "battery"), Some(NotificationLevel::Warning));
        assert_eq!(level("", "battery"), Some(NotificationLevel::Warning));
        assert_eq!(level("battery", "battery"), None);
        assert_eq!(level("battery", "low"), Some(NotificationLevel::Error));
        assert_eq!(level("low", "battery"), None);
        assert_eq!(level("low", "mains"), Some(NotificationLevel::Success));
        assert_eq!(level("", "mains"), None);
        assert_eq!(
            level("mains", "unreachable"),
            Some(NotificationLevel::Warning)
        );
        assert_eq!(level("", "unreachable"), None);
        assert!(
            ups_message("mains", "battery", Some(80.0))
                .unwrap()
                .2
                .contains("80%")
        );
    }

    fn pool(health: &str, replaceable: &[&str]) -> Pool {
        Pool {
            name: "tank".into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Mirror,
            health: health.into(),
            size_bytes: 0,
            used_bytes: 0,
            path: String::new(),
            disks: vec![],
            datasets: vec![],
            parity: None,
            checks: vec![],
            replaceable: replaceable.iter().map(|s| s.to_string()).collect(),
            unproven_disk: None,
            older: None,
            adopted: false,
            files_opened: false,
            replace_interrupted: false,
            not_restored: None,
            gone_files: None,
            second_copy: None,
            replaceable_min_bytes: None,
            vdevs: vec![],
            activity: None,
            encrypted: None,
            tpm_auto_unlock: None,
            locked: None,
            lock_reason: None,
        }
    }

    #[test]
    fn temperatures_against_the_limits() {
        let limits = serde_json::json!({"hddWarning": 45, "hddCritical": 55, "ssdWarning": 60, "ssdCritical": 70});
        assert_eq!(temperature_level(44, true, &limits), "ok");
        assert_eq!(temperature_level(45, true, &limits), "warning");
        assert_eq!(temperature_level(56, true, &limits), "critical");
        assert_eq!(temperature_level(56, false, &limits), "ok");
        assert_eq!(
            temperature_level(71, false, &serde_json::Value::Null),
            "critical"
        );
    }

    #[test]
    fn pool_health_changes_worth_telling() {
        assert_eq!(pool_health_message(None, &pool("online", &[]), 0), None);
        let (level, title, body) =
            pool_health_message(Some("online"), &pool("degraded", &["d"]), 0).unwrap();
        assert_eq!(level, NotificationLevel::Error);
        assert_eq!(title, "Pool tank is degraded");
        assert!(body.contains("Replace it"));
        let mut array = pool("degraded", &["parity"]);
        array.kind = PoolKind::Array;
        array.replace_interrupted = true;
        array.parity = Some(enzimos_server_protocol::ArrayParity {
            mode: "snapraid".into(),
            disk: Some("parity".into()),
            encrypted: true,
            last_sync: None,
        });
        let (_, _, body) = pool_health_message(None, &array, 1).unwrap();
        assert!(body.starts_with("Parity is out of date."));
        let mut older = pool("degraded", &["d", "old"]);
        older.kind = PoolKind::Btrfs;
        older.unproven_disk = Some("old".into());
        older.older = Some(enzimos_server_protocol::OlderState {
            last_change: None,
            split: None,
        });
        let (_, _, body) = pool_health_message(Some("online"), &older, 1).unwrap();
        assert!(body.starts_with("1 disk is missing, and newer files may be on it."));
        let mut unchecked = pool("degraded", &["old"]);
        unchecked.kind = PoolKind::Btrfs;
        unchecked.size_bytes = 1;
        unchecked.unproven_disk = Some("old".into());
        let (_, title, _) = pool_health_message(Some("degraded"), &unchecked, 0).unwrap();
        assert_eq!(title, "Pool tank needs a full check");
        assert_eq!(
            pool_health_message(Some("degraded"), &pool("online", &[]), 0)
                .unwrap()
                .0,
            NotificationLevel::Success
        );
        // Unavailable/faulted pools alert even on first check (e.g. failed import after reboot).
        assert_eq!(
            pool_health_message(None, &pool("unavailable", &[]), 0)
                .unwrap()
                .0,
            NotificationLevel::Error
        );
        assert_eq!(
            pool_health_message(None, &pool("faulted", &[]), 0)
                .unwrap()
                .0,
            NotificationLevel::Error
        );
        assert_eq!(
            pool_health_message(Some("online"), &pool("locked", &[]), 0)
                .unwrap()
                .0,
            NotificationLevel::Warning
        );
    }

    #[test]
    fn only_bad_check_results_are_told() {
        let mut check = PoolCheck {
            kind: "sync".into(),
            schedule: "daily".into(),
            running: false,
            last_started: Some(1),
            last_finished: Some(2),
            last_result: Some("ok".into()),
            detail: String::new(),
            next_due: None,
        };
        assert_eq!(check_message("tower", &check), None);
        check.last_result = Some("failed".into());
        check.detail = "Disk 'd2' is missing.".into();
        let (level, title, body) = check_message("tower", &check).unwrap();
        assert_eq!(level, NotificationLevel::Error);
        assert_eq!(title, "Parity update of tower failed");
        assert!(body.ends_with("Disk 'd2' is missing."), "{body}");
        check.kind = "scrub".into();
        check.last_result = Some("repaired".into());
        assert_eq!(
            check_message("tank", &check).unwrap().1,
            "Scrub of tank repaired damaged data"
        );
    }

    #[test]
    fn smart_pool_assessment_covers_paused_degraded_frozen_rebuild_and_healthy() {
        use serde_json::json;

        let paused = json!({
            "pool": "pool-1",
            "recordState": "needsDecision",
            "decision": {
                "poolName": "home",
                "expected": [
                    {"state": "current", "expected": {"disk": {"model": "DiskA", "serial": "S1"}}},
                    {"state": "missing", "expected": {"disk": {"model": "DiskB", "serial": "S2"}}},
                    {"state": "missing", "expected": {"disk": {"model": "DiskC", "serial": "S3"}}}
                ]
            }
        });
        let a = assess_smart_pool(&paused).unwrap();
        assert_eq!(a.key, "pool-1");
        assert_eq!(a.name, "home");
        assert_eq!(a.rebuilding, None);
        let (level, title, body) = a.problem.unwrap();
        assert_eq!(level, NotificationLevel::Error);
        assert!(
            title.contains("home") && title.contains("access paused"),
            "{title}"
        );
        assert!(
            body.contains("2 disks are missing") && body.contains("DiskB"),
            "{body}"
        );

        let mut lost = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {"name": "home", "health": "partlyLost"},
            "decision": {
                "expected": [{"state": "missing", "expected": {"disk": {"model": "DiskB", "serial": "S2"}}}],
                "waiting": {"for": "onlyCopy", "folders": ["photos"]}
            }
        });
        let body = assess_smart_pool(&lost).unwrap().problem.unwrap().2;
        assert!(
            body.contains("DiskB") && body.contains("only copy of photos"),
            "{body}"
        );
        lost.as_object_mut().unwrap().remove("decision");
        lost["inventory"] = json!({"name": "home", "health": "degraded", "disksMissing": ["DiskB (S2)"], "exposed": ["photos"]});
        let body = assess_smart_pool(&lost).unwrap().problem.unwrap().2;
        assert!(
            body.contains("DiskB (S2)") && body.contains("another disk fails: photos"),
            "{body}"
        );

        let degraded = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "degraded",
                "parityHealth": "ok",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok"
            }
        });
        let a = assess_smart_pool(&degraded).unwrap();
        let (level, title, _) = a.problem.unwrap();
        assert_eq!(level, NotificationLevel::Error);
        assert!(title.contains("degraded"), "{title}");

        let mut damaged = degraded;
        damaged["inventory"]["health"] = json!("ok");
        damaged["findings"] = json!({"damaged": 1, "unlisted": 0});
        let (level, title, body) = assess_smart_pool(&damaged).unwrap().problem.unwrap();
        assert_eq!(level, NotificationLevel::Warning);
        assert!(
            title.contains("damaged") && body.starts_with("1 file "),
            "{body}"
        );

        let frozen = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "parityHealth": "frozen",
                "paritySetStatus": [{"unresolvedScrub": true, "mounted": true, "writable": false}]
            }
        });
        let a = assess_smart_pool(&frozen).unwrap();
        assert_eq!(a.problem.unwrap().0, NotificationLevel::Error);

        let mut checking = frozen;
        checking["inventory"]["paritySetStatus"][0]["paused"] = json!("checking");
        let a = assess_smart_pool(&checking).unwrap();
        assert!(a.problem.is_none() && a.checking);

        let mut unclean = checking;
        unclean["pool"] = json!("unclean");
        unclean["inventory"]["paritySetStatus"][0]["paused"] = json!("uncleanStop");
        let start = std::time::Instant::now();
        let after = |s| {
            assess(&unclean, None)
                .unwrap()
                .settle(start + Duration::from_secs(s))
        };
        for soon in [0, 59] {
            let a = after(soon);
            assert!(a.problem.is_none() && a.checking && a.settling);
        }
        assert!(after(60).problem.unwrap().1.ends_with("is frozen"));
        unclean["inventory"]["paritySetStatus"][0]["state"] = json!("frozen");
        let a = assess(&unclean, None).unwrap();
        assert!(a.problem.is_some() && !a.settling);

        let mut opening = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {"name": "home", "folders": [{"name": "docs", "editingHold": "checking"}]}
        });
        let a = assess_smart_pool(&opening).unwrap();
        assert!(a.problem.is_none() && a.checking);
        opening["inventory"]["folders"][0]["editingHold"] = json!("checkFailed");
        let a = assess_smart_pool(&opening).unwrap();
        assert_eq!(a.problem.unwrap().0, NotificationLevel::Error);

        let rebuilding = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "fastMirrorStatus": [{"degraded": false, "mounted": true, "rebuilding": true}]
            }
        });
        let a = assess_smart_pool(&rebuilding).unwrap();
        assert!(a.problem.is_none());
        assert_eq!(a.rebuilding, Some(true));

        let mut copying = rebuilding;
        copying["inventory"]["fastMirrorHealth"] = json!("degraded");
        copying["inventory"]["fastMirrorStatus"][0] = json!({
            "degraded": true, "mounted": true, "rebuilding": true, "nextAction": "rebuilding"
        });
        assert!(assess_smart_pool(&copying).unwrap().problem.is_none());
        copying["inventory"]["fastMirrorStatus"][0]["missingSide"] = json!("ssd");
        assert!(assess_smart_pool(&copying).unwrap().problem.is_some());

        let healthy = json!({
            "pool": "pool-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "parityHealth": "ok",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok"
            }
        });
        let a = assess_smart_pool(&healthy).unwrap();
        assert!(a.problem.is_none());
        assert_eq!(a.rebuilding, Some(false));

        let mut finishing = healthy;
        finishing["rebuild"] = json!({"stage":"check", "unattended":true});
        let a = assess_smart_pool(&finishing).unwrap();
        assert!(a.checking && a.problem.unwrap().1.starts_with("Checking"));
        assert_eq!(a.rebuilding, None);
        finishing["rebuild"] = json!(null);
        finishing["inventory"]["folders"] = json!([{"canEdit":false}]);
        assert_eq!(assess_smart_pool(&finishing).unwrap().rebuilding, None);
        let destroyed = json!({"pool": "pool-1", "recordState": "destroyed"});
        assert!(assess_smart_pool(&destroyed).is_none());
    }
}

const AUTOMATION_REPEAT_THRESHOLD: u64 = 5;
const AUTOMATION_REPEAT_COOLDOWN_SECS: i64 = 3600;
const AUTOMATION_TRACKER_SETTING: &str = "automation.failure_tracker";

#[derive(Default, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ScriptFailureState {
    notified_first: bool,
    last_notified_at: i64,
    last_notified_run_id: String,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct AutomationFailureTracker {
    scripts: std::collections::HashMap<String, ScriptFailureState>,
}

impl AutomationFailureTracker {
    fn from_setting(raw: Option<&str>) -> Self {
        raw.and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }

    fn to_setting(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }
}

enum AutomationAlert {
    Clear,
    Notify(NotificationLevel, String, String),
}

impl AutomationFailureTracker {
    fn observe(
        &mut self,
        id: &str,
        name: &str,
        consecutive: u64,
        latest_run_id: Option<&str>,
        latest_status: Option<&str>,
        now: i64,
    ) -> Option<AutomationAlert> {
        if consecutive == 0 {
            if self.scripts.remove(id).is_some() {
                return Some(AutomationAlert::Clear);
            }
            return None;
        }
        let run_id = latest_run_id?;
        let status = latest_status.unwrap_or("failed");
        let entry = self.scripts.entry(id.to_owned()).or_default();
        if entry.last_notified_run_id == run_id {
            return None;
        }
        if !entry.notified_first {
            entry.notified_first = true;
            entry.last_notified_at = now;
            entry.last_notified_run_id = run_id.to_owned();
            return Some(AutomationAlert::Notify(
                NotificationLevel::Warning,
                format!("Scheduled script {name} failed"),
                format!(
                    "The scheduled run ended with {status}. Open Automation to inspect its log."
                ),
            ));
        }
        if consecutive >= AUTOMATION_REPEAT_THRESHOLD
            && now.saturating_sub(entry.last_notified_at) >= AUTOMATION_REPEAT_COOLDOWN_SECS
        {
            entry.last_notified_at = now;
            entry.last_notified_run_id = run_id.to_owned();
            return Some(AutomationAlert::Notify(
                NotificationLevel::Error,
                format!("Scheduled script {name} keeps failing"),
                format!(
                    "The scheduled script has failed {consecutive} times in a row (latest: {status}). Open Automation to inspect or disarm it."
                ),
            ));
        }
        None
    }
}

fn spawn_automation_watch(state: AppState) {
    tokio::spawn(async move {
        let initial = state
            .store
            .run(|conn| store::setting(conn, AUTOMATION_TRACKER_SETTING))
            .await
            .ok()
            .flatten();
        let mut tracker = AutomationFailureTracker::from_setting(initial.as_deref());
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            interval.tick().await;
            let Ok(reply) = state.system.query("automation-failures").await else {
                continue;
            };
            let Some(scripts) = reply["scripts"].as_array() else {
                continue;
            };
            let now = state.now();
            let mut dirty = false;
            for item in scripts {
                let Some(id) = item["id"].as_str() else {
                    continue;
                };
                let name = item["name"].as_str().unwrap_or(id);
                let consecutive = item["consecutiveFailures"].as_u64().unwrap_or(0);
                let latest_run_id = item["latestRunId"].as_str();
                let latest_status = item["latestStatus"].as_str();
                let key = format!("automation:fail:{id}");
                match tracker.observe(id, name, consecutive, latest_run_id, latest_status, now) {
                    Some(AutomationAlert::Clear) => {
                        let _ = crate::inbox::clear(&state, key).await;
                        dirty = true;
                    }
                    Some(AutomationAlert::Notify(level, title, body)) => {
                        let _ = condition(&state, "automation", &key, level, title, body).await;
                        dirty = true;
                    }
                    None => {}
                }
            }
            if dirty && let Some(encoded) = tracker.to_setting() {
                let _ = state
                    .store
                    .run(move |conn| {
                        store::set_setting(conn, AUTOMATION_TRACKER_SETTING, Some(&encoded))
                    })
                    .await;
            }
        }
    });
}

#[cfg(test)]
mod automation_failure_notify_tests {
    use super::*;

    #[test]
    fn persists_tracker_state_across_restart_so_old_failures_are_not_resent_and_warnings_clear() {
        let mut before = AutomationFailureTracker::default();
        assert!(matches!(
            before.observe("s1", "nightly", 1, Some("r1"), Some("exit 42"), 1_000),
            Some(AutomationAlert::Notify(NotificationLevel::Warning, _, _))
        ));

        // Simulate API restart by round-tripping through the persisted setting.
        let saved = before.to_setting().expect("serializes");
        let mut after = AutomationFailureTracker::from_setting(Some(&saved));

        // Same failed run after restart must NOT re-send the notification.
        assert!(
            after
                .observe("s1", "nightly", 1, Some("r1"), Some("exit 42"), 1_200)
                .is_none()
        );

        // When the script later succeeds after restart, the warning MUST clear.
        assert!(matches!(
            after.observe("s1", "nightly", 0, Some("r2"), Some("exit 0"), 1_500),
            Some(AutomationAlert::Clear)
        ));
    }

    #[test]
    fn notifies_on_first_failure_and_again_after_threshold_and_cooldown() {
        let mut tracker = AutomationFailureTracker::default();

        // 1st failure notifies with Warning.
        match tracker.observe("s1", "nightly", 1, Some("r1"), Some("exit 42"), 1_000) {
            Some(AutomationAlert::Notify(NotificationLevel::Warning, title, body)) => {
                assert!(title.contains("nightly"));
                assert!(body.contains("exit 42"));
            }
            _ => panic!("expected warning on first failure"),
        }

        // Duplicate poll of same run is suppressed.
        assert!(
            tracker
                .observe("s1", "nightly", 1, Some("r1"), Some("exit 42"), 1_030)
                .is_none()
        );

        // Failures 2..4 are suppressed.
        assert!(
            tracker
                .observe("s1", "nightly", 2, Some("r2"), Some("exit 42"), 1_120)
                .is_none()
        );
        assert!(
            tracker
                .observe("s1", "nightly", 4, Some("r4"), Some("exit 42"), 1_360)
                .is_none()
        );

        // 5th failure within cooldown is suppressed.
        assert!(
            tracker
                .observe("s1", "nightly", 5, Some("r5"), Some("exit 42"), 2_000)
                .is_none()
        );

        // 6th failure after 1h cooldown notifies with Error.
        match tracker.observe("s1", "nightly", 6, Some("r6"), Some("exit 42"), 5_000) {
            Some(AutomationAlert::Notify(NotificationLevel::Error, title, body)) => {
                assert!(title.contains("keeps failing"));
                assert!(body.contains("6 times in a row"));
            }
            _ => panic!("expected error after threshold and cooldown"),
        }

        // Same run ID after another cooldown is still suppressed.
        assert!(
            tracker
                .observe("s1", "nightly", 6, Some("r6"), Some("exit 42"), 9_000)
                .is_none()
        );

        // Success clears and resets tracker so a later failure notifies again.
        assert!(matches!(
            tracker.observe("s1", "nightly", 0, Some("r7"), Some("exit 0"), 9_100),
            Some(AutomationAlert::Clear)
        ));
        assert!(matches!(
            tracker.observe("s1", "nightly", 1, Some("r8"), Some("exit 1"), 9_200),
            Some(AutomationAlert::Notify(NotificationLevel::Warning, _, _))
        ));
    }
}

const ACTIVE_BOOT: &str = "power.active_boot";

fn unclean_shutdown(previous: Option<&str>, current: &str) -> bool {
    previous.is_some_and(|id| id != current)
}

/// A service restart within the same boot is not a power failure.
pub async fn check_unclean_shutdown(state: &AppState) {
    let Ok(id) = tokio::fs::read_to_string("/proc/sys/kernel/random/boot_id").await else {
        return;
    };
    let result = state
        .store
        .run(move |conn| {
            let previous = store::setting(conn, ACTIVE_BOOT)?;
            store::set_setting(conn, ACTIVE_BOOT, Some(id.trim()))?;
            Ok(unclean_shutdown(previous.as_deref(), id.trim()))
        })
        .await;
    if matches!(result, Ok(true)) {
        let _ = notify_about(
            state,
            "system",
            NotificationLevel::Warning,
            "The server recovered from an unclean shutdown".into(),
            "Check your pools, apps, and virtual machines after the unexpected restart.".into(),
        )
        .await;
    }
}

pub async fn mark_clean_shutdown(state: &AppState) {
    let _ = state
        .store
        .run(|conn| store::set_setting(conn, ACTIVE_BOOT, None))
        .await;
}

#[cfg(test)]
mod unclean_shutdown_tests {
    use super::unclean_shutdown;

    #[test]
    fn flags_only_a_different_unfinished_boot() {
        assert!(!unclean_shutdown(None, "new"));
        assert!(!unclean_shutdown(Some("new"), "new"));
        assert!(unclean_shutdown(Some("old"), "new"));
    }

    #[test]
    fn pool_space_notifies_once_per_level_and_rearms_after_drop() {
        use super::pool_space_transition;
        let size = 1000;
        assert_eq!(pool_space_transition(0, 849, size), (0, None));
        assert_eq!(pool_space_transition(0, 850, size), (85, Some(85)));
        assert_eq!(pool_space_transition(85, 840, size), (85, None));
        assert_eq!(pool_space_transition(85, 950, size), (95, Some(95)));
        assert_eq!(pool_space_transition(95, 900, size), (95, None));
        assert_eq!(pool_space_transition(95, 890, size), (85, None));
        assert_eq!(pool_space_transition(85, 790, size), (0, None));
        assert_eq!(pool_space_transition(0, 960, size), (95, Some(95)));
    }
}
