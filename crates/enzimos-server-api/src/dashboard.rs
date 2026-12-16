//! The dashboard's live data: system figures and notifications pushed as
//! server-sent events, the disk list, and the disk-health watcher.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{Disk, DiskHealth, Notification, NotificationLevel, SystemStats};
use serde::Deserialize;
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
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/events", get(events))
        .route("/notifications", get(list_notifications))
        .route("/notifications/read", post(read_notifications))
        .route("/disks", get(disks))
}

/// `GET /api/v1/events`: `stats` and `notification` events for signed-in
/// users; pairing codes for the account that is pairing and for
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
            Update::Notification(n) => Event::default().event("notification").json_data(n),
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

async fn list_notifications(
    State(state): State<AppState>,
    _signed_in: SignedIn,
) -> Result<Json<Vec<Notification>>> {
    Ok(Json(
        state
            .store
            .run(|conn| store::notifications(conn, 100))
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadRequest {
    up_to: i64,
}

async fn read_notifications(
    State(state): State<AppState>,
    _signed_in: SignedIn,
    Json(req): Json<ReadRequest>,
) -> Result<StatusCode> {
    state
        .store
        .run(move |conn| store::mark_read(conn, req.up_to))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn disks(State(state): State<AppState>, _signed_in: SignedIn) -> Result<Json<Vec<Disk>>> {
    Ok(Json(fetch_disks(&state).await?))
}

async fn fetch_disks(state: &AppState) -> Result<Vec<Disk>> {
    let answer = state.system.query("disks").await?;
    serde_json::from_value(answer).map_err(Error::internal)
}

/// Records a notification and pushes it to everyone watching.
pub async fn notify(
    state: &AppState,
    level: NotificationLevel,
    title: String,
    body: String,
) -> Result<Notification> {
    let at = state.now();
    let notification = state
        .store
        .run(move |conn| store::insert_notification(conn, at, level, &title, &body))
        .await?;
    // No receivers is fine: nobody is watching the dashboard right now.
    let _: std::result::Result<usize, _> = state
        .updates
        .send(Update::Notification(notification.clone()));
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

/// Compares each disk with the health last recorded and notifies about
/// changes worth acting on. A disk seen for the first time is recorded
/// quietly unless it already needs attention.
pub async fn check_disks(state: &AppState) -> Result<()> {
    for disk in fetch_disks(state).await? {
        let (id, health, notes) = (
            disk.id.clone(),
            health_name(disk.health),
            disk.health_notes.join("; "),
        );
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
            notify(state, level, title, body).await?;
        }
        let (h, n) = (health.to_owned(), notes.clone());
        state
            .store
            .run(move |conn| store::set_disk_health(conn, &id, &h, &n))
            .await?;
    }
    Ok(())
}

/// Samples /proc every [`STATS_INTERVAL`] and checks disks every
/// [`DISK_CHECK_INTERVAL`] for as long as the service runs.
pub fn spawn_background(state: AppState) {
    let stats_state = state.clone();
    tokio::spawn(async move {
        let mut sampler = Sampler::default();
        let mut interval = tokio::time::interval(STATS_INTERVAL);
        loop {
            interval.tick().await;
            let reading = tokio::task::spawn_blocking(Reading::read).await;
            let Ok(reading) = reading else { continue };
            let stats = sampler.sample(&reading, std::time::Instant::now());
            *stats_state.latest_stats.lock().expect("stats lock") = Some(stats.clone());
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
            if let Err(e) = check_disks(&state).await {
                tracing::warn!(message = %e.message, "disk health check failed");
            }
        }
    });
}
