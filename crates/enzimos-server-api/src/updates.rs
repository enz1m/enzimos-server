//! System updates in the dashboard: what the server runs, checking the
//! channel, the schedule, and a notification when an update or a return to
//! the restore point ends. Installing and rolling back are operations
//! (`system-update`, `system-rollback`), planned and submitted like any other.

use std::time::Duration;

use axum::extract::State;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{NotificationLevel, UpdateOutcomeKind, UpdateSchedule, UpdateStatus};
use serde_json::json;

use crate::auth::Admin;
use crate::error::{Error, Result};
use crate::system::Call;
use crate::{AppState, random, store};

const ONCE: &str = "update-install-at";
const SCHEDULE: &str = "update-schedule";
/// The outcome last notified, by its time.
const NOTIFIED: &str = "update-notified";
/// The day automatic updates last ran, `YYYY-MM-DD`.
const RAN_ON: &str = "update-auto-ran-on";
const ACTOR: &str = "automatic updates";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/updates", get(status))
        .route("/updates/check", post(check))
        .route("/updates/schedule", put(set_schedule))
        .route(
            "/updates/install-at",
            put(install_at).delete(cancel_install),
        )
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Once {
    install_at: i64,
}

async fn install_at(
    State(state): State<AppState>,
    _admin: Admin,
    Json(req): Json<Once>,
) -> Result<Json<Once>> {
    if !(1..=25 * 3600).contains(&req.install_at.saturating_sub(state.now())) {
        return Err(Error::bad_request(
            "request-invalid",
            "Choose a time in the next 25 hours",
        ));
    }
    let at = req.install_at.to_string();
    state
        .store
        .run(move |conn| store::set_setting(conn, ONCE, Some(&at)))
        .await?;
    Ok(Json(req))
}

async fn cancel_install(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<axum::http::StatusCode> {
    state
        .store
        .run(|conn| store::set_setting(conn, ONCE, None))
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

fn claim_once(conn: &rusqlite::Connection, now: i64) -> Result<bool> {
    let Some(at) = store::setting(conn, ONCE)?.and_then(|v| v.parse::<i64>().ok()) else {
        return Ok(false);
    };
    if at > now {
        return Ok(false);
    }
    store::set_setting(conn, ONCE, None)?;
    Ok(now.saturating_sub(at) < 300)
}

fn default_schedule() -> UpdateSchedule {
    UpdateSchedule {
        enabled: false,
        time: "03:30".into(),
    }
}

async fn schedule(state: &AppState) -> UpdateSchedule {
    state
        .store
        .run(|conn| store::setting(conn, SCHEDULE))
        .await
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(default_schedule)
}

async fn read_status(state: &AppState) -> Result<UpdateStatus> {
    let mut answer = state.system.query("update-status").await?;
    answer["installAt"] = json!(
        setting(state, ONCE)
            .await
            .and_then(|v| v.parse::<i64>().ok())
    );
    answer["schedule"] = serde_json::to_value(schedule(state).await).map_err(Error::internal)?;
    serde_json::from_value(answer).map_err(Error::internal)
}

async fn status(State(state): State<AppState>, _admin: Admin) -> Result<Json<UpdateStatus>> {
    Ok(Json(read_status(&state).await?))
}

/// `POST /api/v1/updates/check`: asks the channel; the answer arrives in
/// `GET /updates` once `checking` is false.
async fn check(State(state): State<AppState>, _admin: Admin) -> Result<Json<UpdateStatus>> {
    state.system.query("update-check").await?;
    Ok(Json(read_status(&state).await?))
}

/// `HH:MM`.
pub fn valid_time(time: &str) -> bool {
    let Some((h, m)) = time.split_once(':') else {
        return false;
    };
    h.len() == 2
        && m.len() == 2
        && h.parse::<u8>().is_ok_and(|h| h < 24)
        && m.parse::<u8>().is_ok_and(|m| m < 60)
}

async fn set_schedule(
    State(state): State<AppState>,
    _admin: Admin,
    Json(req): Json<UpdateSchedule>,
) -> Result<Json<UpdateSchedule>> {
    if !valid_time(&req.time) {
        return Err(Error::bad_request("request-invalid", "the time is HH:MM"));
    }
    let text = serde_json::to_string(&req).map_err(Error::internal)?;
    state
        .store
        .run(move |conn| store::set_setting(conn, SCHEDULE, Some(&text)))
        .await?;
    Ok(Json(req))
}

/// The notification for an outcome.
pub fn message(
    outcome: &enzimos_server_protocol::UpdateOutcome,
) -> (NotificationLevel, String, String) {
    let release = |r: &Option<enzimos_server_protocol::Release>| {
        r.as_ref().map_or_else(
            || "the previous release".to_owned(),
            |r| format!("release {} of {}", r.sequence, r.released),
        )
    };
    match outcome.outcome {
        UpdateOutcomeKind::Updated => (
            NotificationLevel::Success,
            "Server updated".into(),
            format!("The server now runs {}. Its restore point keeps the system as it was before.", release(&outcome.running)),
        ),
        UpdateOutcomeKind::RolledBack => (
            NotificationLevel::Info,
            "Returned to the restore point".into(),
            format!("The server runs {} again. Pools and apps' data were not changed.", release(&outcome.running)),
        ),
        UpdateOutcomeKind::Interrupted => (
            NotificationLevel::Warning,
            "The update was interrupted".into(),
            "The server returned to how it was before the update. Pools and apps' data were not changed. Check for updates again.".into(),
        ),
        UpdateOutcomeKind::FailedToStart => (
            NotificationLevel::Error,
            "The updated system did not start".into(),
            "The server returned to how it was before the update. Pools and apps' data were not changed.".into(),
        ),
    }
}

async fn setting(state: &AppState, key: &'static str) -> Option<String> {
    state
        .store
        .run(move |conn| store::setting(conn, key))
        .await
        .ok()
        .flatten()
}

async fn set(state: &AppState, key: &'static str, value: String) {
    let _ = state
        .store
        .run(move |conn| store::set_setting(conn, key, Some(&value)))
        .await;
}

/// Posts the outcome of the last update once.
async fn notify_outcome(state: &AppState) {
    let Ok(status) = read_status(state).await else {
        return;
    };
    let Some(outcome) = status.outcome else {
        return;
    };
    let notified: i64 = setting(state, NOTIFIED)
        .await
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if outcome.at <= notified {
        return;
    }
    set(state, NOTIFIED, outcome.at.to_string()).await;
    let (level, title, mut body) = message(&outcome);
    if outcome.outcome == UpdateOutcomeKind::Updated
        && let Some(running) = outcome.running.as_ref()
        && let Some(check) = status.last_check
        && check.release.as_ref() == Some(running)
        && !check.summary.trim().is_empty()
    {
        // The dashboard preview only shows the first two lines.
        body = format!("{}\n{body}", check.summary.trim());
    }
    let _ = crate::dashboard::condition(state, "updates", "update", level, title, body).await;
}

/// The local date and `HH:MM` in the server's time zone.
async fn local_now(state: &AppState) -> Option<(String, String)> {
    let zone = state
        .system
        .query("time-zone")
        .await
        .ok()
        .and_then(|v| v["timeZone"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "UTC".into());
    let tz = jiff::tz::TimeZone::get(&zone).unwrap_or(jiff::tz::TimeZone::UTC);
    let now = jiff::Timestamp::now().to_zoned(tz);
    Some((
        now.strftime("%Y-%m-%d").to_string(),
        now.strftime("%H:%M").to_string(),
    ))
}

/// At the scheduled time, once a day: check, then install a newer release.
async fn automatic(state: &AppState) {
    let schedule = schedule(state).await;
    let now = state.now();
    let once = state
        .store
        .run(move |conn| claim_once(conn, now))
        .await
        .unwrap_or(false);
    if !schedule.enabled && !once {
        return;
    }
    let Some((today, time)) = local_now(state).await else {
        return;
    };
    if schedule.enabled
        && time == schedule.time
        && setting(state, RAN_ON).await.as_deref() != Some(today.as_str())
    {
        set(state, RAN_ON, today).await;
    } else if !once {
        return;
    }
    if let Err(reason) = attempt(state, once).await {
        tracing::warn!(reason, "scheduled update failed");
        if once
            && let Err(e) = crate::dashboard::notify_about(
                state,
                "updates",
                NotificationLevel::Warning,
                "Scheduled update did not start".into(),
                format!("{reason} Check for updates and schedule another installation."),
            )
            .await
        {
            tracing::error!(?e, "could not record scheduled update failure");
        }
    }
}

async fn checked_status(state: &AppState) -> Result<UpdateStatus, &'static str> {
    state
        .system
        .query("update-check")
        .await
        .map_err(|_| "The update check could not start.")?;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if let Ok(status) = read_status(state).await
            && !status.checking
        {
            return Ok(status);
        }
    }
}

async fn prepares_new_disk(state: &AppState) -> bool {
    let Ok(status) = state.system.query("smart-pool-status").await else {
        return false;
    };
    let pools = status["pools"].as_array().into_iter().flatten();
    pools
        .flat_map(|p| p["inventory"]["fastMirrorStatus"].as_array())
        .flatten()
        .any(|mirror| mirror["preparing"].is_u64())
}

fn skip_trial(
    once: bool,
    outcome: &enzimos_server_protocol::UpdateOutcome,
    release: &enzimos_server_protocol::Release,
) -> bool {
    !once
        && outcome.outcome == UpdateOutcomeKind::FailedToStart
        && outcome.attempted.as_ref().is_some_and(|last| {
            last.channel == release.channel && last.sequence == release.sequence
        })
}

async fn attempt(state: &AppState, once: bool) -> Result<(), &'static str> {
    if prepares_new_disk(state).await {
        return Err("A lost disk is being replaced.");
    }
    let status = tokio::time::timeout(Duration::from_secs(600), checked_status(state))
        .await
        .map_err(|_| "The update check timed out.")??;
    if !status.supported {
        return Err("This server cannot install updates.");
    }
    let release = status
        .last_check
        .as_ref()
        .filter(|c| c.error.is_none())
        .and_then(|c| c.release.as_ref())
        .ok_or("The update check failed.")?;
    let newer = status
        .installed
        .as_ref()
        .is_none_or(|i| release.sequence > i.sequence);
    // Only the daily schedule stands down. Install tonight is an explicit retry.
    if !newer
        || status
            .outcome
            .as_ref()
            .is_some_and(|last| skip_trial(once, last, release))
    {
        return Ok(());
    }
    let id: String = random::bytes::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let planned = state
        .system
        .call(Call::Plan {
            id: id.clone(),
            operation: "system-update".into(),
            params: json!({ "sequence": release.sequence }),
            actor: ACTOR.into(),
        })
        .await;
    let record = planned.map_err(|_| "The update could not be planned.")?;
    let digest = record["planSha256"]
        .as_str()
        .ok_or("The update plan was incomplete.")?;
    state
        .system
        .call(Call::Submit {
            id,
            plan_sha256: digest.to_owned(),
        })
        .await
        .map_err(|_| "The update could not be submitted.")?;
    let _ = crate::dashboard::notify_about(
        state,
        "updates",
        NotificationLevel::Info,
        "Updating the server".into(),
        format!(
            "Automatic updates are installing release {} of {}. The server restarts when it is done.",
            release.sequence, release.released
        ),
    )
    .await;
    Ok(())
}

/// Notifications for update outcomes, and automatic updates.
pub fn spawn(state: AppState) {
    if !state.is_configured() {
        let setup = state.clone();
        tokio::spawn(async move {
            if let Err(e) = setup
                .system
                .call(Call::Query {
                    name: "update-check".into(),
                    params: json!({"setup": true}),
                })
                .await
            {
                tracing::warn!(code = e.code, "could not check for updates during setup");
            }
        });
    }
    tokio::spawn(async move {
        // Give the root service time to finish what a restart left to do.
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            interval.tick().await;
            notify_outcome(&state).await;
            automatic(&state).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_failed_trial_is_skipped() {
        let mut release = enzimos_server_protocol::Release {
            channel: "stable".into(),
            sequence: 3,
            released: "2026-12-01".into(),
        };
        let mut outcome = enzimos_server_protocol::UpdateOutcome {
            outcome: UpdateOutcomeKind::FailedToStart,
            attempted: Some(release.clone()),
            running: None,
            at: 0,
        };
        assert!(skip_trial(false, &outcome, &release));
        assert!(!skip_trial(true, &outcome, &release));
        release.sequence += 1;
        assert!(!skip_trial(false, &outcome, &release));
        release.sequence -= 1;
        release.channel = "other".into();
        assert!(!skip_trial(false, &outcome, &release));
        outcome.outcome = UpdateOutcomeKind::Updated;
        assert!(!skip_trial(
            false,
            &outcome,
            outcome.attempted.as_ref().unwrap()
        ));
    }

    #[test]
    fn a_one_shot_is_claimed_only_once_and_never_hours_late() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .unwrap();
        store::set_setting(&conn, ONCE, Some("300")).unwrap();
        assert!(!claim_once(&conn, 299).unwrap());
        assert!(claim_once(&conn, 301).unwrap());
        assert!(!claim_once(&conn, 302).unwrap());
        store::set_setting(&conn, ONCE, Some("300")).unwrap();
        assert!(!claim_once(&conn, 1000).unwrap());
        assert!(store::setting(&conn, ONCE).unwrap().is_none());
    }
}
