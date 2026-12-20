//! The dashboard's live data: system figures and notifications pushed as
//! server-sent events, the disk list, and the disk-health watcher.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Disk, DiskHealth, Notification, NotificationLevel, Pool, PoolCheck, StorageOverview,
    SystemStats,
};

use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};

use crate::auth::SignedIn;
use crate::error::{Error, Result};
use crate::stats::{Reading, Sampler};
use crate::{AppState, store};

/// How often system figures are sampled and pushed.
pub const STATS_INTERVAL: Duration = Duration::from_secs(2);
/// How often disk health is checked.
pub const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// What the event stream carries.
#[derive(Debug, Clone)]
pub enum Update {
    Stats(SystemStats),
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
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/history", get(crate::history::query))
        .route("/settings/hardware", post(crate::history::hardware))
        .route("/events", get(events))
        .merge(crate::inbox::routes())
        .route("/disks", get(disks))
}

/// `GET /api/v1/events`: stats for signed-in users, notifications for administrators, pairing codes for the account that is pairing and for
/// administrators; `devices` when the device list changes.
async fn events(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let admin = signed_in.account.role == enzimos_server_protocol::Role::Admin;
    let account = signed_in.account.name.clone();
    let latest = state.latest_stats.lock().expect("stats lock").clone();
    let first = tokio_stream::iter(latest.map(Update::Stats));
    let live = BroadcastStream::new(state.updates.subscribe()).filter_map(|u| u.ok());
    let stream = first.chain(live).filter_map(move |update| {
        let event = match update {
            Update::Stats(stats) => Event::default().event("stats").json_data(stats),
            Update::Notification(n) if admin => Event::default().event("notification").json_data(n),
            Update::Pairing(p) if admin || p.account == account => {
                Event::default().event("pairing").json_data(p)
            }
            Update::PairingDone(id) => Ok(Event::default().event("pairing-done").data(id)),
            Update::Devices => Ok(Event::default().event("devices").data("changed")),
            _ => return None,
        };
        event.ok().map(Ok)
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn disks(State(state): State<AppState>, _signed_in: SignedIn) -> Result<Json<Vec<Disk>>> {
    Ok(Json(fetch_disks(&state).await?))
}

async fn fetch_disks(state: &AppState) -> Result<Vec<Disk>> {
    let answer = state.system.query("disks").await?;
    serde_json::from_value(answer).map_err(Error::internal)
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

pub(crate) async fn condition(
    state: &AppState,
    event: &str,
    key: &str,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    publish(state, event, Some(key.to_owned()), level, title, body).await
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
    let notification = state
        .store
        .run(move |conn| {
            crate::inbox::record(conn, at, &kind, key.as_deref(), level, &title, &body)
        })
        .await?;
    // No receivers is fine: nobody is watching the dashboard right now.
    let _: std::result::Result<usize, _> = state
        .updates
        .send(Update::Notification(notification.clone()));
    crate::alerts::dispatch(state, event, &notification);
    Ok(notification)
}

fn health_name(health: DiskHealth) -> &'static str {
    match health {
        DiskHealth::Good => "good",
        DiskHealth::Attention => "attention",
        DiskHealth::Failing => "failing",
        DiskHealth::Unknown => "unknown",
    }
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
    for w in crate::vms::workload_list(apps.as_ref(), vms.as_ref()).items {
        let key = format!("{}:{}", w.kind, w.id);
        present.insert(key.clone());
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
                format!("{action} of {item} {status}"),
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
        let label = format!("{} ({})", disk.model, disk.name);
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

/// Compares each disk with the health last recorded and notifies about
/// changes worth acting on. A disk seen for the first time is recorded
/// quietly unless it already needs attention.
pub async fn check_disks(state: &AppState) -> Result<()> {
    let disks = fetch_disks(state).await?;
    crate::history::temperatures(state, &disks).await;
    check_temperatures(state, &disks).await;
    let inventory = state.system.query("smart-pool-status").await.ok();
    if let Some(pools) = inventory.as_ref().and_then(|v| v["pools"].as_array()) {
        for pool in pools {
            let inv = &pool["inventory"];
            let Some(name) = inv["name"].as_str() else {
                continue;
            };
            let mirrors = inv["fastMirrorStatus"].as_array().into_iter().flatten();
            let rebuilding = mirrors.clone().any(|m| m["rebuilding"] == true);
            let degraded = inv["degraded"] == true
                || inv["quarantined"] == true
                || inv["frozen"] == true
                || mirrors
                    .clone()
                    .any(|m| m["degraded"] == true || m["mounted"] == false)
                || inv["cacheStatus"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["degraded"] == true || c["fenced"] == true || c["bypassed"] == true);
            let label = format!("Smart pool {name}");
            observe(
                state,
                "pools",
                &format!("smart:{name}"),
                &label,
                degraded.then_some("Needs attention"),
                NotificationLevel::Error,
            )
            .await?;
            observe(
                state,
                "pools",
                &format!("rebuild:smart:{name}"),
                &label,
                rebuilding.then_some("Mirror rebuilding"),
                NotificationLevel::Info,
            )
            .await?;
        }
    }
    for disk in disks {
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
        if !changed {
            continue;
        }
        let label = format!("{} ({})", disk.model, disk.name);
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
            condition(state, "disks", &format!("disk:{id}"), level, title, body).await?;
        }
        let (h, n) = (health.to_owned(), notes.clone());
        state
            .store
            .run(move |conn| store::set_disk_health(conn, &id, &h, &n))
            .await?;
    }
    Ok(())
}

/// What to say when a pool's health changes from `previous` (`None` the
/// first time it is seen).
pub fn pool_health_message(
    previous: Option<&str>,
    pool: &Pool,
) -> Option<(NotificationLevel, String, String)> {
    let name = &pool.name;
    let was_bad = previous.is_some_and(|p| p != "online");
    match pool.health.as_str() {
        "online" if was_bad => Some((
            NotificationLevel::Success,
            format!("Pool {name} is healthy again"),
            "All of its disks are working.".into(),
        )),
        "online" => None,
        "locked" => Some((
            NotificationLevel::Warning,
            format!("Pool {name} is locked"),
            "Its disks are encrypted. Unlock it on the Pools page with the Unraid passphrase."
                .into(),
        )),
        "degraded" if pool.replaceable.is_empty() => Some((
            NotificationLevel::Error,
            format!("Pool {name} is degraded"),
            "A disk is missing or failing. Check the Pools page.".into(),
        )),
        "degraded" => Some((
            NotificationLevel::Error,
            format!("Pool {name} is degraded"),
            "A disk is missing or failing. Replace it on the Pools page; nothing is lost yet."
                .into(),
        )),
        // Never seen working: nothing changed for the worse.
        _ if previous.is_none() => None,
        other => Some((
            NotificationLevel::Error,
            format!("Pool {name} is {other}"),
            "Its files can't be reached. Check its disks on the Pools page.".into(),
        )),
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

/// Notifies about pools whose health changed and checks that finished
/// badly since the last look.
pub async fn check_pools(state: &AppState) -> Result<()> {
    let answer = state.system.query("storage").await?;
    let overview: StorageOverview = serde_json::from_value(answer).map_err(Error::internal)?;
    for pool in &overview.pools {
        let key = format!("pool:{}", pool.name);
        let lookup = key.clone();
        let previous = state
            .store
            .run(move |conn| store::disk_health(conn, &lookup))
            .await?;
        let previous_health = previous.as_ref().map(|(h, _)| h.as_str());
        if previous_health != Some(pool.health.as_str()) {
            if let Some((level, title, body)) = pool_health_message(previous_health, pool) {
                condition(state, "pools", &key, level, title, body).await?;
            }
            let health = pool.health.clone();
            state
                .store
                .run(move |conn| store::set_disk_health(conn, &key, &health, ""))
                .await?;
        }
        observe(
            state,
            "pools",
            &format!("rebuild:{}", pool.name),
            &format!("Pool {}", pool.name),
            pool.activity.as_deref(),
            NotificationLevel::Info,
        )
        .await?;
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
            if seen.as_ref().is_some_and(|(at, _)| *at == stamp) {
                continue;
            }
            if let Some((level, title, body)) = check_message(&pool.name, check) {
                condition(state, "checks", &key, level, title, body).await?;
            } else {
                crate::inbox::clear(state, key.clone()).await?;
            }
            let result = check.last_result.clone().unwrap_or_default();
            state
                .store
                .run(move |conn| store::set_disk_health(conn, &key, &stamp, &result))
                .await?;
        }
    }
    Ok(())
}

/// Samples /proc every [`STATS_INTERVAL`] and checks disks every
/// [`DISK_CHECK_INTERVAL`] for as long as the service runs.
pub fn spawn_background(state: AppState) {
    crate::md_events::spawn(state.clone());
    crate::replication::spawn(state.clone());
    crate::alerts::spawn_summary(state.clone());
    spawn_ups_watch(state.clone());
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
    tokio::spawn(async move {
        // Let the root service start before the first check.
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut interval = tokio::time::interval(DISK_CHECK_INTERVAL);
        loop {
            interval.tick().await;
            // Retried every round until it has run once completely.
            crate::accounts::clear_legacy_share_logins(&state).await;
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
            if let Ok(accounts) = accounts
                && let Err(e) = state
                    .system
                    .call(crate::system::Call::RefreshSmartShares { accounts })
                    .await
            {
                tracing::warn!(message=%e.message,"Smart share reconciliation failed");
            }
            if let Err(e) = check_disks(&state).await {
                tracing::warn!(message = %e.message, "disk health check failed");
            }
            if let Err(e) = check_pools(&state).await {
                tracing::warn!(message = %e.message, "pool health check failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{PoolKind, PoolLayout};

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
        assert_eq!(pool_health_message(None, &pool("online", &[])), None);
        let (level, title, body) =
            pool_health_message(Some("online"), &pool("degraded", &["d"])).unwrap();
        assert_eq!(level, NotificationLevel::Error);
        assert_eq!(title, "Pool tank is degraded");
        assert!(body.contains("Replace it"));
        assert_eq!(
            pool_health_message(Some("degraded"), &pool("online", &[]))
                .unwrap()
                .0,
            NotificationLevel::Success
        );
        // Never seen working: not news.
        assert_eq!(pool_health_message(None, &pool("unavailable", &[])), None);
        assert_eq!(
            pool_health_message(Some("online"), &pool("locked", &[]))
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
}
