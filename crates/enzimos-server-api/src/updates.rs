//! System updates in the dashboard: what the server runs, checking the
//! channel, the schedule, and a notification when an update or a return to
//! the restore point ends. Installing and rolling back are operations
//! (`system-update`, `system-rollback`), planned and submitted like any other.

use std::time::Duration;

use tokio::time::Instant;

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
/// When a requested installation was last cancelled.
const CANCELLED: &str = "update-install-cancelled";
const SCHEDULE: &str = "update-schedule";
const ENABLED_NOTICE: &str = "update-schedule-enabled-notice";
/// The outcome last notified, by its time.
const NOTIFIED: &str = "update-notified";
/// The day automatic updates last ran, `YYYY-MM-DD`.
const RAN_ON: &str = "update-auto-ran-on";
const PENDING: &str = "update-auto-pending";
const ACTOR: &str = "automatic updates";
const BUSY_RETRY_INTERVAL: Duration = Duration::from_secs(10 * 60);
const BUSY_RETRY_WINDOW: Duration = Duration::from_secs(4 * 60 * 60);

const POOL_BUSY: &str = "A storage pool was still filling or checking a disk.";

const AUTO_NOT_BEFORE: &str = "update-auto-not-before";
const SETUP_HOLD: &str = "update-setup-started";
const SETUP_GRACE: i64 = 24 * 60 * 60;
const MAX_ONCE_LEAD: i64 = 25 * 60 * 60;

#[derive(Clone, PartialEq, Eq)]
enum Trigger {
    Daily(String),
    Once(i64),
}

struct Retry {
    trigger: Trigger,
    last_try: Option<Instant>,
    give_up_at: Instant,
    reason: &'static str,
}

impl Retry {
    fn new(trigger: Trigger, give_up_at: Instant) -> Self {
        Self {
            trigger,
            last_try: None,
            give_up_at,
            reason: "The server was busy.",
        }
    }

    fn due(&self, now: Instant) -> bool {
        now < self.give_up_at
            && self
                .last_try
                .is_none_or(|last| now.duration_since(last) >= BUSY_RETRY_INTERVAL)
    }
}

#[derive(Default)]
struct Night {
    daily: Option<Retry>,
    once: Option<Retry>,
    running: Option<(
        Trigger,
        tokio::task::JoinHandle<std::result::Result<(), AttemptError>>,
    )>,
}

enum AttemptError {
    Retry(&'static str),
    Failed(&'static str),
}

impl From<&'static str> for AttemptError {
    fn from(reason: &'static str) -> Self {
        Self::Failed(reason)
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/updates", get(status))
        .route("/updates/check", post(check))
        .route("/updates/schedule", put(set_schedule))
        .route("/updates/setup-finished", post(setup_finished))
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
    if !(1..=MAX_ONCE_LEAD).contains(&req.install_at.saturating_sub(state.now())) {
        return Err(Error::bad_request(
            "request-invalid",
            "Choose a time in the next 25 hours",
        ));
    }
    let at = req.install_at.to_string();
    state
        .store
        .run(move |conn| {
            // The clock may have been ahead when the last one was cancelled.
            if store::setting(conn, CANCELLED)?
                .and_then(|cancelled| cancelled.parse::<i64>().ok())
                .is_some_and(|cancelled| cancelled >= req.install_at)
            {
                store::set_setting(conn, CANCELLED, None)?;
            }
            store::set_setting(conn, ONCE, Some(&at))
        })
        .await?;
    Ok(Json(req))
}

async fn cancel_install(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<axum::http::StatusCode> {
    let now = state.now().to_string();
    state
        .store
        .run(move |conn| {
            // One that is being tried tonight is no longer saved there.
            store::set_setting(conn, CANCELLED, Some(&now))?;
            store::set_setting(conn, ONCE, None)
        })
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub(crate) fn hold_setup(conn: &rusqlite::Connection, now: i64) -> Result<()> {
    initialize_schedule(conn)?;
    store::set_setting(conn, SETUP_HOLD, Some(&now.to_string()))
}

async fn setup_finished(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<axum::http::StatusCode> {
    state
        .store
        .run(|conn| store::set_setting(conn, SETUP_HOLD, None))
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn setup_held(state: &AppState) -> bool {
    setting(state, SETUP_HOLD)
        .await
        .and_then(|value| value.parse::<i64>().ok())
        .is_some_and(|at| (0..SETUP_GRACE).contains(&state.now().saturating_sub(at)))
}

fn default_schedule() -> UpdateSchedule {
    UpdateSchedule {
        enabled: true,
        time: "03:30".into(),
    }
}

pub(crate) fn initialize_schedule(conn: &rusqlite::Connection) -> Result<()> {
    let text = serde_json::to_string(&default_schedule()).map_err(Error::internal)?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
        [SCHEDULE, &text],
    )?;
    Ok(())
}

async fn schedule(state: &AppState) -> Result<UpdateSchedule> {
    let configured = state.is_configured();
    let now = state.now();
    let (schedule, notice) = state.store.run(move |conn| {
        if let Some(text) = store::setting(conn, SCHEDULE)? {
            return Ok((serde_json::from_str(&text).map_err(Error::internal)?, None));
        }
        let mut schedule = default_schedule();
        if !configured {
            schedule.enabled = false;
            return Ok((schedule, None));
        }
        let tx = conn.transaction()?;
        initialize_schedule(&tx)?;
        let note = store::insert_notification(
            &tx, now, NotificationLevel::Info,
            "Automatic updates are on",
            "After a 24-hour notice period, the server installs updates at 03:30 and restarts if needed. You can change the time or turn this off under Updates.",
        )?;
        tx.execute("UPDATE notifications SET category='updates' WHERE id=?1", [note.id])?;
        store::set_setting(&tx, ENABLED_NOTICE, Some(&note.id.to_string()))?;
        store::set_setting(&tx, AUTO_NOT_BEFORE, Some(&now.saturating_add(SETUP_GRACE).to_string()))?;
        tx.commit()?;
        Ok((schedule, Some(note)))
    }).await?;
    if let Some(note) = notice {
        let _ = state
            .updates
            .send(crate::dashboard::Update::Notification(note));
    }
    Ok(schedule)
}

async fn status_for(state: &AppState, account: i64) -> Result<UpdateStatus> {
    let mut status = read_status(state).await?;
    if let Some(limit) = status.waits_until {
        let zone = time_zone(state).await;
        status.waits_until = last_start(limit, &status.schedule, status.install_at, &zone)
            .filter(|at| *at > state.now());
    }
    status.schedule_notice = state
        .store
        .run(move |conn| {
            use rusqlite::OptionalExtension;
            let id = store::setting(conn, ENABLED_NOTICE)?.and_then(|id| id.parse::<i64>().ok());
            Ok(conn
                .query_row(
                    "SELECT id FROM notifications WHERE id=?1 AND NOT EXISTS
                (SELECT 1 FROM notification_state WHERE item=?1 AND account=?2)",
                    rusqlite::params![id, account],
                    |r| r.get(0),
                )
                .optional()?)
        })
        .await?;
    Ok(status)
}

/// The first time an update starts that still runs, or is tried again, once
/// it has waited until `limit`.
fn last_start(
    limit: i64,
    schedule: &UpdateSchedule,
    once: Option<i64>,
    zone: &jiff::tz::TimeZone,
) -> Option<i64> {
    const DAY: i64 = 24 * 60 * 60;
    let from = limit - (BUSY_RETRY_WINDOW - BUSY_RETRY_INTERVAL).as_secs() as i64;
    let once = once.map(|at| at + ((from - at).max(0) as u64).div_ceil(DAY as u64) as i64 * DAY);
    let daily = || {
        let time: jiff::civil::Time = schedule.time.parse().ok()?;
        let day = jiff::Timestamp::from_second(from)
            .ok()?
            .to_zoned(zone.clone())
            .date();
        [Some(day), day.tomorrow().ok()]
            .into_iter()
            .flatten()
            .filter_map(|day| day.to_datetime(time).to_zoned(zone.clone()).ok())
            .map(|at| at.timestamp().as_second())
            .find(|at| *at >= from)
    };
    let daily = schedule.enabled.then(daily).flatten();
    once.into_iter().chain(daily).min()
}

async fn scheduled_time(state: &AppState) -> Option<i64> {
    if let Some(saved) = setting(state, ONCE).await {
        return saved.parse().ok();
    }
    let (at, until) = (*state.update_retry.lock().unwrap())?;
    (Instant::now() < until && requested(state, &Trigger::Once(at)).await).then_some(at)
}

async fn read_status(state: &AppState) -> Result<UpdateStatus> {
    let mut answer = state.system.query("update-status").await?;
    answer["installAt"] = json!(scheduled_time(state).await);
    answer["schedule"] = serde_json::to_value(schedule(state).await?).map_err(Error::internal)?;
    serde_json::from_value(answer).map_err(Error::internal)
}

async fn status(State(state): State<AppState>, Admin(admin): Admin) -> Result<Json<UpdateStatus>> {
    Ok(Json(status_for(&state, admin.account.id).await?))
}

/// `POST /api/v1/updates/check`: asks the channel; the answer arrives in
/// `GET /updates` once `checking` is false.
async fn check(State(state): State<AppState>, Admin(admin): Admin) -> Result<Json<UpdateStatus>> {
    state.system.query("update-check").await?;
    Ok(Json(status_for(&state, admin.account.id).await?))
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
    let skipped = |r: &Option<enzimos_server_protocol::Release>| {
        r.as_ref().map_or_else(String::new, |r| {
            format!(
                " Automatic updates skip {} from now on. You can still install it yourself.",
                release(&Some(r.clone()))
            )
        })
    };
    match outcome.outcome {
        UpdateOutcomeKind::Updated => (
            NotificationLevel::Success,
            "Server updated".into(),
            format!(
                "The server now runs {}. Its restore point keeps the system as it was before.",
                release(&outcome.running)
            ),
        ),
        UpdateOutcomeKind::RolledBack => (
            NotificationLevel::Info,
            "Returned to the restore point".into(),
            format!(
                "The server runs {} again. Pools and apps' data were not changed.{}",
                release(&outcome.running),
                skipped(&outcome.attempted)
            ),
        ),
        UpdateOutcomeKind::Interrupted => (
            NotificationLevel::Warning,
            "The update was interrupted".into(),
            "Check the current release and try again. Pools and apps' data were not changed."
                .into(),
        ),
        UpdateOutcomeKind::NotInstalled => (
            NotificationLevel::Error,
            "The update could not be installed".into(),
            format!(
                "The server returned to how it was before the update. Pools and apps' data were not changed.{}",
                skipped(&outcome.attempted)
            ),
        ),
        UpdateOutcomeKind::FailedToStart => (
            NotificationLevel::Error,
            "The update was not confirmed".into(),
            format!(
                "The server returned to how it was before the update. Pools and apps' data were not changed.{}",
                skipped(&outcome.attempted)
            ),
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
    if skipped_at_night(outcome.outcome)
        && let Some(release) = outcome.attempted.as_ref()
    {
        let key = failed_release_key(release);
        if let Err(e) = state
            .store
            .run(move |conn| {
                conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, '1') ON CONFLICT(key) DO NOTHING",
                [&key],
            )?;
                Ok(())
            })
            .await
        {
            tracing::error!(?e, "could not remember a failed update");
            return;
        }
    }
    let key = json!([outcome.at, outcome.outcome, outcome.attempted]).to_string();
    if setting(state, NOTIFIED).await.as_ref() == Some(&key) {
        return;
    }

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
    if crate::dashboard::condition(state, "updates", "update", level, title, body)
        .await
        .is_ok()
    {
        set(state, NOTIFIED, key).await;
    }
}

async fn time_zone(state: &AppState) -> jiff::tz::TimeZone {
    let zone = state
        .system
        .query("time-zone")
        .await
        .ok()
        .and_then(|v| v["timeZone"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "UTC".into());
    jiff::tz::TimeZone::get(&zone).unwrap_or(jiff::tz::TimeZone::UTC)
}

/// The local date and `HH:MM` in the server's time zone.
async fn local_now(state: &AppState) -> Option<(String, String)> {
    let now = jiff::Timestamp::now().to_zoned(time_zone(state).await);
    Some((
        now.strftime("%Y-%m-%d").to_string(),
        now.strftime("%H:%M").to_string(),
    ))
}

async fn consume_once(state: &AppState, saved: String) -> Result<bool> {
    state
        .store
        .run(move |conn| {
            Ok(conn.execute(
                "DELETE FROM settings WHERE key=?1 AND value=?2",
                [ONCE, &saved],
            )? != 0)
        })
        .await
}

/// While a pool keeps the update waiting, it is tried again the next night.
async fn wait_for_pools(state: &AppState, run: &Retry) -> bool {
    let Trigger::Once(at) = run.trigger else {
        return false;
    };
    let next = at + 24 * 60 * 60;
    if run.reason != POOL_BUSY || next <= state.now() {
        return false;
    }
    state
        .store
        .run(move |conn| {
            if store::setting(conn, CANCELLED)?
                .and_then(|v| v.parse::<i64>().ok())
                .is_some_and(|cancelled| cancelled >= at)
            {
                return Ok(true);
            }
            if store::setting(conn, ONCE)?.is_some() {
                return Ok(false);
            }
            store::set_setting(conn, ONCE, Some(&next.to_string()))?;
            Ok(true)
        })
        .await
        .unwrap_or(false)
}

async fn warn_once(state: &AppState, reason: &str) {
    if let Err(e) = crate::dashboard::notify_about(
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

#[derive(serde::Serialize, serde::Deserialize)]
struct Pending {
    id: String,
    installed: Option<enzimos_server_protocol::Release>,
}

async fn save_pending(state: &AppState, pending: Option<Pending>) -> Result<()> {
    state
        .store
        .run(move |conn| {
            let value = pending
                .map(|p| serde_json::to_string(&p))
                .transpose()
                .map_err(Error::internal)?;
            store::set_setting(conn, PENDING, value.as_deref())
        })
        .await
}

// Only the scheduler writes this setting. Once the submission task has ended,
// a lost reply or an API restart must not turn into a second submission.
async fn reconcile(state: &AppState) -> Result<bool> {
    let Some(value) = state
        .store
        .run(|conn| store::setting(conn, PENDING))
        .await?
    else {
        return Ok(true);
    };
    let Ok(pending) = serde_json::from_str::<Pending>(&value) else {
        // An unreadable note must never stop later updates.
        save_pending(state, None).await?;
        return Ok(true);
    };
    match state
        .system
        .call(Call::Status {
            id: pending.id.clone(),
        })
        .await
    {
        Ok(record) => match record["state"].as_str() {
            Some("queued" | "running") | None => return Ok(false),
            Some("completed") => {
                save_pending(state, None).await?;
                return Ok(true);
            }
            // A crash between saving the id and submitting leaves a plan.
            Some("planned") => {
                let _ = state.system.call(Call::Cancel { id: pending.id }).await;
                save_pending(state, None).await?;
                return Ok(false);
            }
            Some("cancelled" | "failed" | "uncertain") => {}
            _ => return Ok(false),
        },
        Err(e) if e.code == "not-found" => {}
        Err(e) => return Err(e),
    }
    let status = read_status(state).await?;
    if status.installed.is_none() && pending.installed.is_some() {
        return Ok(false);
    }
    if status.installed == pending.installed {
        warn_once(state, "The update did not finish.").await;
    }
    save_pending(state, None).await?;
    Ok(true)
}

/// Claim the daily minute on the regular tick, even while Install tonight is working.
async fn automatic(state: &AppState, night: &mut Night) {
    if !state.is_configured() || setup_held(state).await {
        return;
    }
    let Ok(schedule) = schedule(state).await else {
        return;
    };
    let tick = Instant::now();
    if night.daily.as_ref().is_some_and(|run| {
        !schedule.enabled || run.trigger != Trigger::Daily(schedule.time.clone())
    }) {
        night.daily = None;
    }
    if night.daily.is_none()
        && schedule.enabled
        && setting(state, AUTO_NOT_BEFORE)
            .await
            .and_then(|value| value.parse::<i64>().ok())
            // The clock may have been ahead when it was stored.
            .is_none_or(|at| !(1..=SETUP_GRACE).contains(&at.saturating_sub(state.now())))
        && let Some((today, time)) = local_now(state).await
        && time == schedule.time
        && setting(state, RAN_ON).await.as_deref() != Some(&today)
    {
        set(state, RAN_ON, today).await;
        night.daily = Some(Retry::new(Trigger::Daily(time), tick + BUSY_RETRY_WINDOW));
    }

    if let Some(run) = &night.once
        && !requested(state, &run.trigger).await
    {
        night.once = None;
        *state.update_retry.lock().unwrap() = None;
    }
    if night.once.is_none()
        && let Some(saved) = setting(state, ONCE).await
    {
        let now = state.now();
        let window = BUSY_RETRY_WINDOW.as_secs() as i64;
        match saved
            .parse::<i64>()
            .ok()
            .map(|at| (at, now.saturating_sub(at)))
        {
            Some((at, age)) if (0..window).contains(&age) => {
                // A rollback must never restore the request that started the update.
                if matches!(consume_once(state, saved).await, Ok(true)) {
                    let remaining = Duration::from_secs((window - age) as u64);
                    night.once = Some(Retry::new(Trigger::Once(at), tick + remaining));
                    *state.update_retry.lock().unwrap() = Some((at, tick + remaining));
                }
            }
            Some((_, age)) if (-MAX_ONCE_LEAD..0).contains(&age) => {}
            _ => {
                if matches!(consume_once(state, saved).await, Ok(true)) {
                    warn_once(state, "The scheduled time is no longer valid.").await;
                }
            }
        }
    }

    if let Some((_, work)) = night.running.as_ref() {
        if !work.is_finished() {
            return;
        }
        let (trigger, work) = night.running.take().expect("finished attempt");
        let slot = match trigger {
            Trigger::Daily(_) => &mut night.daily,
            Trigger::Once(_) => &mut night.once,
        };
        if let Some(run) = slot.as_mut().filter(|run| run.trigger == trigger) {
            let outcome = work.await.unwrap_or(Err(AttemptError::Failed(
                "The update could not be started.",
            )));
            if let Trigger::Once(at) = trigger {
                *state.update_retry.lock().unwrap() =
                    matches!(outcome, Err(AttemptError::Retry(_))).then_some((at, run.give_up_at));
            }
            match outcome {
                // One failed check must not hide that a pool was in the way.
                Err(AttemptError::Retry(_)) if run.reason == POOL_BUSY => {}
                Err(AttemptError::Retry(reason)) => run.reason = reason,
                result => {
                    *slot = None;
                    let reason = match result {
                        Err(AttemptError::Failed(reason)) => Some(reason),
                        _ => None,
                    };
                    if let Some(reason) = reason {
                        if matches!(trigger, Trigger::Once(_)) {
                            warn_once(state, reason).await;
                        } else {
                            tracing::warn!(reason, "scheduled update failed");
                        }
                    }
                }
            }
        }
    }

    if !matches!(reconcile(state).await, Ok(true)) {
        return;
    }

    if night
        .daily
        .as_ref()
        .is_some_and(|run| tick >= run.give_up_at)
    {
        night.daily = None;
    }
    if night
        .once
        .as_ref()
        .is_some_and(|run| tick >= run.give_up_at)
        && let Some(run) = night.once.take()
        && requested(state, &run.trigger).await
        && !wait_for_pools(state, &run).await
    {
        warn_once(state, run.reason).await;
    }
    if let Some(run) = night
        .once
        .as_mut()
        .filter(|run| run.due(tick))
        .or_else(|| night.daily.as_mut().filter(|run| run.due(tick)))
    {
        run.last_try = Some(tick);
        let (trigger, deadline) = (run.trigger.clone(), run.give_up_at);
        let state = state.clone();
        let choice = trigger.clone();
        let work = tokio::spawn(async move { attempt(&state, &choice, deadline).await });
        night.running = Some((trigger, work));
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

fn failed_release_key(release: &enzimos_server_protocol::Release) -> String {
    format!(
        "update-failed-start:{}:{}",
        release.channel, release.sequence
    )
}

/// Trying such a release again every night would only restart the server.
fn skipped_at_night(outcome: UpdateOutcomeKind) -> bool {
    matches!(
        outcome,
        UpdateOutcomeKind::FailedToStart
            | UpdateOutcomeKind::NotInstalled
            | UpdateOutcomeKind::RolledBack
    )
}

fn skip_trial(
    requested_at: Option<i64>,
    outcome: &enzimos_server_protocol::UpdateOutcome,
    release: &enzimos_server_protocol::Release,
) -> bool {
    requested_at.is_none()
        && skipped_at_night(outcome.outcome)
        && outcome.attempted.as_ref().is_some_and(|last| {
            last.channel == release.channel && last.sequence == release.sequence
        })
}

const STARTING: &str = "The previous update is still starting.";

async fn attempt(
    state: &AppState,
    trigger: &Trigger,
    deadline: Instant,
) -> std::result::Result<(), AttemptError> {
    if !requested(state, trigger).await {
        return Ok(());
    }
    let status = tokio::time::timeout(Duration::from_secs(600), checked_status(state))
        .await
        .map_err(|_| AttemptError::Retry("The update check timed out."))?
        .map_err(AttemptError::Retry)?;
    if status
        .last_check
        .as_ref()
        .is_some_and(|check| check.error.is_some())
    {
        return Err(AttemptError::Retry("The update check failed."));
    }
    let once = matches!(trigger, Trigger::Once(_));
    if !status.supported {
        return Err("This server cannot install updates.".into());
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
    if !newer {
        return Ok(());
    }
    let requested_at = match trigger {
        Trigger::Once(at) => Some(*at),
        Trigger::Daily(_) => None,
    };
    if status
        .outcome
        .as_ref()
        .is_some_and(|last| skip_trial(requested_at, last, release))
    {
        return Ok(());
    }
    if !once {
        let key = failed_release_key(release);
        let known_failure = state
            .store
            .run(move |conn| store::setting(conn, &key))
            .await
            .map_err(|_| "The server could not check for failed updates.")?
            .is_some();
        if known_failure {
            return Ok(());
        }
    }
    if !requested(state, trigger).await {
        return Ok(());
    }
    if Instant::now() >= deadline {
        return Err(AttemptError::Retry("The update could not start in time."));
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
    let record = planned.map_err(|e| match e.code {
        "boot-change-pending" => AttemptError::Retry(STARTING),
        _ => AttemptError::Failed("The update could not be planned."),
    })?;
    let digest = record["planSha256"]
        .as_str()
        .ok_or("The update plan was incomplete.")?;
    save_pending(
        state,
        Some(Pending {
            id: id.clone(),
            installed: status.installed.clone(),
        }),
    )
    .await
    .map_err(|_| "The update could not be tracked.")?;
    if once {
        *state.update_retry.lock().unwrap() = None;
    }
    if !requested(state, trigger).await || Instant::now() >= deadline {
        let _ = state.system.call(Call::Cancel { id }).await;
        let _ = save_pending(state, None).await;
        return Ok(());
    }
    let mut record = match state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: digest.to_owned(),
        })
        .await
    {
        Ok(record) => record,
        Err(e) if matches!(e.code, "server-busy" | "boot-change-pending") => {
            if save_pending(state, None).await.is_err() {
                return Ok(());
            }
            let _ = state.system.call(Call::Cancel { id }).await;
            if e.code == "boot-change-pending" {
                return Err(AttemptError::Retry(STARTING));
            }
            return Err(busy(state).await);
        }
        Err(_) => return Ok(()),
    };
    while record["state"] == "queued" || record["state"] == "running" {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Ok(next) = state.system.call(Call::Status { id: id.clone() }).await else {
            return Ok(());
        };
        record = next;
    }
    let result = match (record["state"].as_str(), record["error"].as_str()) {
        (Some("completed"), _) => Ok(()),
        (_, Some("boot-change-pending")) => Err(AttemptError::Retry(STARTING)),
        (Some("cancelled"), Some("server-busy")) => Err(busy(state).await),
        (_, Some("channel-unreachable" | "download-unavailable" | "plan-stale")) => {
            Err(AttemptError::Retry("The update check failed."))
        }
        // Reconcile against the installed release before reporting failure.
        _ => return Ok(()),
    };
    if save_pending(state, None).await.is_err() {
        return Ok(());
    }
    result?;
    let _ = crate::dashboard::notify_about(
        state,
        "updates",
        NotificationLevel::Info,
        "Restart requested after the update".into(),
        format!(
            "The server requested a restart after installing release {} of {}.",
            release.sequence, release.released
        ),
    )
    .await;
    Ok(())
}

async fn requested(state: &AppState, trigger: &Trigger) -> bool {
    match trigger {
        Trigger::Daily(time) => schedule(state)
            .await
            .is_ok_and(|s| s.enabled && s.time == *time),
        Trigger::Once(at) => setting(state, CANCELLED)
            .await
            .and_then(|cancelled| cancelled.parse::<i64>().ok())
            .is_none_or(|cancelled| cancelled < *at),
    }
}

async fn busy(state: &AppState) -> AttemptError {
    let pool = read_status(state)
        .await
        .is_ok_and(|s| s.waits_until.is_some());
    AttemptError::Retry(if pool {
        POOL_BUSY
    } else {
        "The server was busy."
    })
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
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut night = Night::default();
        loop {
            interval.tick().await;
            notify_outcome(&state).await;
            automatic(&state, &mut night).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_lost_status_reply_is_not_an_outcome() {
        for (terminal, warnings) in [("failed", 1), ("completed", 0)] {
            let system = crate::system::FixedSystem::default().with(
                "update-status",
                json!({
                    "supported": true, "checking": false, "source": {"url":"test","custom":false}
                }),
            );
            let state = AppState::for_tests(None).0.with_system(system.clone());
            save_pending(
                &state,
                Some(Pending {
                    id: "scheduled".into(),
                    installed: None,
                }),
            )
            .await
            .unwrap();
            let notices = || state.store.run(|conn| store::notifications(conn, 10));
            assert!(reconcile(&state).await.is_err());
            assert!(notices().await.unwrap().is_empty());
            system.set("status", json!({"state": terminal}));
            assert!(reconcile(&state).await.unwrap());
            assert!(reconcile(&state).await.unwrap());
            assert_eq!(notices().await.unwrap().len(), warnings);
            assert_eq!(
                system
                    .calls()
                    .iter()
                    .filter(|c| matches!(c, Call::Status { id } if id == "scheduled"))
                    .count(),
                2
            );
        }
    }

    #[test]
    fn only_a_release_that_failed_or_was_left_is_skipped() {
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
        assert!(skip_trial(None, &outcome, &release));
        assert!(!skip_trial(Some(0), &outcome, &release));
        assert!(!skip_trial(Some(1), &outcome, &release));
        for kind in [
            UpdateOutcomeKind::NotInstalled,
            UpdateOutcomeKind::RolledBack,
        ] {
            outcome.outcome = kind;
            assert!(skip_trial(None, &outcome, &release));
        }
        outcome.outcome = UpdateOutcomeKind::Interrupted;
        assert!(!skip_trial(None, &outcome, &release));
        outcome.outcome = UpdateOutcomeKind::FailedToStart;
        release.sequence += 1;
        assert!(!skip_trial(None, &outcome, &release));
        release.sequence -= 1;
        release.channel = "other".into();
        assert!(!skip_trial(None, &outcome, &release));
        outcome.outcome = UpdateOutcomeKind::Updated;
        assert!(!skip_trial(
            None,
            &outcome,
            outcome.attempted.as_ref().unwrap()
        ));
    }

    #[tokio::test]
    async fn a_cancelled_installation_does_not_come_back_the_next_night() {
        let state = AppState::for_tests(None).0;
        let at = state.now() - 60;
        let mut run = Retry::new(Trigger::Once(at), Instant::now());
        assert!(requested(&state, &run.trigger).await);
        *state.update_retry.lock().unwrap() = Some((at, Instant::now()));
        assert_eq!(scheduled_time(&state).await, None);
        *state.update_retry.lock().unwrap() = Some((at, Instant::now() + BUSY_RETRY_WINDOW));
        assert_eq!(scheduled_time(&state).await, Some(at));
        assert!(!wait_for_pools(&state, &run).await);
        run.reason = POOL_BUSY;
        assert!(wait_for_pools(&state, &run).await);
        let next = setting(&state, ONCE).await.unwrap();
        assert_eq!(next, (at + 24 * 60 * 60).to_string());
        set(&state, CANCELLED, state.now().to_string()).await;
        state
            .store
            .run(|conn| store::set_setting(conn, ONCE, None))
            .await
            .unwrap();
        assert_eq!(scheduled_time(&state).await, None);
        assert!(!requested(&state, &run.trigger).await);
        assert!(requested(&state, &Trigger::Once(state.now() + 60)).await);
    }

    #[tokio::test]
    async fn a_setup_that_began_in_the_future_holds_nothing_back() {
        let state = AppState::for_tests(None).0;
        for (began, held) in [(-60, true), (SETUP_GRACE * 400, false)] {
            set(&state, SETUP_HOLD, (state.now() + began).to_string()).await;
            assert_eq!(setup_held(&state).await, held);
        }
    }

    #[test]
    fn retries_are_spaced_and_stop_at_the_deadline() {
        let first = Instant::now();
        let mut retry = Retry::new(Trigger::Once(1), first + BUSY_RETRY_WINDOW);
        assert!(retry.due(first));
        retry.last_try = Some(first);
        assert!(!retry.due(first + BUSY_RETRY_INTERVAL - Duration::from_secs(1)));
        assert!(retry.due(first + BUSY_RETRY_INTERVAL));
        assert!(!retry.due(first + BUSY_RETRY_WINDOW));
    }
}
