//! Apps: the catalogue, installed apps, their icons and logs. Changes go
//! through the operations in `storage.rs` (`app-install`, ...).

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use enzimos_server_protocol::{
    AppDetails, AppUpdatePolicy, AppsOverview, CustomWebPort, NotificationLevel, RunningApp,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{Admin, SignedIn};
use crate::error::{Error, Result};
use crate::random;
use crate::store;
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/apps", get(overview))
        .route("/apps/backup", axum::routing::post(backup))
        .route("/apps/{id}/details", get(details))
        .route("/apps/running", get(running))
        .route("/apps/usage", get(usage))
        .route("/apps/{id}/icon", get(icon))
        .route("/apps/{id}/screenshots/{index}", get(screenshot))
        .route("/apps/{id}/logs", get(logs))
        .route("/apps/{id}/first-login", axum::routing::post(first_login))
}

async fn first_login(
    State(state): State<AppState>,
    _admin: crate::auth::LocalAdmin,
    Path(id): Path<String>,
) -> Result<Response> {
    valid_id(&id)?;
    let answer = query(&state, "app-first-login", json!({ "id": id })).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(answer)).into_response())
}

async fn backup(
    State(state): State<AppState>,
    _admin: Admin,
    Json(request): Json<Value>,
) -> Result<Response> {
    let reply = state.system.call(Call::AppBackup(request)).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response())
}

fn valid_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(Error::bad_request("request-invalid", "not an app id"))
    }
}

pub(crate) async fn query(state: &AppState, name: &str, params: Value) -> Result<Value> {
    state
        .system
        .call(Call::Query {
            name: name.into(),
            params,
        })
        .await
}

#[derive(Deserialize)]
struct Refresh {
    #[serde(default)]
    refresh: bool,
}

async fn overview(
    State(state): State<AppState>,
    _admin: Admin,
    Query(q): Query<Refresh>,
) -> Result<Json<AppsOverview>> {
    let answer = query(
        &state,
        "apps",
        json!({ "refresh": q.refresh, "dashboard": true }),
    )
    .await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct CustomSummary {
    pub id: String,
    pub name: String,
    pub running: bool,
    #[serde(default)]
    pub ports: Vec<u16>,
    pub web: Option<CustomWebPort>,
}

pub(crate) async fn custom_summary(state: &AppState) -> Vec<CustomSummary> {
    state
        .system
        .query("custom-app-summary")
        .await
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// `GET /api/v1/apps/running`: the apps everyone may open, for the overview.
/// Members see only names, state and addresses, never the configuration.
async fn running(
    State(state): State<AppState>,
    _signed_in: SignedIn,
) -> Result<Json<Vec<RunningApp>>> {
    let answer = query(
        &state,
        "apps",
        json!({ "refresh": false, "dashboard": true }),
    )
    .await?;
    let overview: AppsOverview = serde_json::from_value(answer).map_err(Error::internal)?;
    let custom = custom_summary(&state).await;
    Ok(Json(
        overview
            .installed
            .into_iter()
            .map(|a| RunningApp {
                id: a.id,
                name: a.name,
                status: a.status,
                web_url: a.web_url,
                custom_web: None,
                waiting: a.waiting,
                has_icon: a.has_icon,
            })
            .chain(
                custom
                    .into_iter()
                    .filter(|a| a.running)
                    .map(|a| RunningApp {
                        id: a.id,
                        name: a.name,
                        status: "running".into(),
                        web_url: None,
                        custom_web: a.web,
                        waiting: None,
                        has_icon: false,
                    }),
            )
            .collect(),
    ))
}

async fn details(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
) -> Result<Json<AppDetails>> {
    valid_id(&id)?;
    let answer = query(&state, "app-details", json!({ "id": id })).await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
    ))
}

/// The icon as an image; the catalogue's CI checked it, and the headers keep
/// it inert even if opened directly.
async fn icon(
    State(state): State<AppState>,
    _signed_in: SignedIn,
    Path(id): Path<String>,
) -> Result<Response> {
    valid_id(&id)?;
    let answer = query(&state, "app-icon", json!({ "id": id })).await?;
    let svg = answer["svg"].as_str().unwrap_or_default().to_owned();
    let mut response = svg.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct Lines {
    #[serde(default)]
    lines: Option<u32>,
}

async fn logs(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<String>,
    Query(q): Query<Lines>,
) -> Result<Json<Value>> {
    valid_id(&id)?;
    Ok(Json(
        query(
            &state,
            "app-logs",
            json!({ "id": id, "lines": q.lines.unwrap_or(200) }),
        )
        .await?,
    ))
}

/// `GET /api/v1/apps/{id}/screenshots/{index}`: one of the catalogue's screenshots of the app.
async fn screenshot(
    State(state): State<AppState>,
    _admin: Admin,
    Path((id, index)): Path<(String, u32)>,
) -> Result<Response> {
    valid_id(&id)?;
    let answer = query(
        &state,
        "app-screenshot",
        json!({ "id": id, "index": index }),
    )
    .await?;
    let image = data_encoding::BASE64
        .decode(answer["webp"].as_str().unwrap_or_default().as_bytes())
        .map_err(Error::internal)?;
    let mut response = image.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(response)
}

async fn usage(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>> {
    Ok(Json(query(&state, "app-usage", json!({})).await?))
}

const APP_UPDATES_RAN_ON: &str = "app_updates_ran_on";
const APP_UPDATES_ACTOR: &str = "automatic-app-updates";

async fn local_date_hour(state: &AppState) -> Option<(String, u8)> {
    let zone = state
        .system
        .query("time-zone")
        .await
        .ok()?
        .get("timeZone")?
        .as_str()?
        .to_owned();
    let tz = jiff::tz::TimeZone::get(&zone).ok()?;
    let now = jiff::Timestamp::now().to_zoned(tz);
    Some((now.strftime("%Y-%m-%d").to_string(), now.hour() as u8))
}

async fn wait_operation(state: &AppState, id: &str) -> std::result::Result<(), String> {
    let poll = if cfg!(test) {
        Duration::from_millis(10)
    } else {
        Duration::from_secs(5)
    };
    for _ in 0..360 {
        if let Ok(record) = state.system.call(Call::Status { id: id.to_owned() }).await {
            match record["state"].as_str() {
                Some("completed" | "succeeded") => return Ok(()),
                Some("failed") => {
                    let reason = record["error"]
                        .as_str()
                        .or_else(|| record["error"]["message"].as_str())
                        .or_else(|| record["error"]["code"].as_str())
                        .unwrap_or("The update failed.");
                    return Err(reason.to_owned());
                }
                _ => {}
            }
        }
        tokio::time::sleep(poll).await;
    }
    Err("The update timed out.".into())
}

/// Evaluates scheduled updates for all installed apps once.
pub(crate) async fn run_scheduled_updates(state: &AppState) {
    let Ok(answer) = query(
        state,
        "apps",
        json!({ "refresh": false, "dashboard": false }),
    )
    .await
    else {
        return;
    };
    let Ok(overview) = serde_json::from_value::<AppsOverview>(answer) else {
        return;
    };
    for app in overview.installed {
        let key = format!("app-update:{}", app.id);
        let Some(next) = app.update.as_deref() else {
            let _ = crate::inbox::clear(state, key).await;
            continue;
        };
        match app.update_policy.unwrap_or_default() {
            AppUpdatePolicy::Off => {}
            AppUpdatePolicy::Notify => {
                let _ = crate::dashboard::condition(
                    state,
                    "updates",
                    &key,
                    NotificationLevel::Info,
                    format!("Update available for {}", app.name),
                    format!(
                        "{} {next} is available (currently {}). Open Apps to review and update.",
                        app.name, app.version
                    ),
                )
                .await;
            }
            AppUpdatePolicy::Auto => {
                if !app.update_expansions.is_empty()
                    || app.manual_migrations
                    || app.update_by_hand == Some(true)
                {
                    let _ = crate::dashboard::condition(
                        state,
                        "updates",
                        &key,
                        NotificationLevel::Warning,
                        format!("{} update needs review", app.name),
                        format!(
                            "{} {next} needs your review and was not applied automatically. Open Apps to update.",
                            app.name
                        ),
                    )
                    .await;
                    continue;
                }
                let op_id: String = random::bytes::<16>()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let planned = state
                    .system
                    .call(Call::Plan {
                        id: op_id.clone(),
                        operation: "app-update".into(),
                        params: json!({ "id": app.id, "acceptPermissions": false }),
                        actor: APP_UPDATES_ACTOR.into(),
                    })
                    .await;
                let outcome = match planned {
                    Ok(record) => match record["planSha256"].as_str() {
                        Some(digest) => match state
                            .system
                            .call(Call::Submit {
                                id: op_id.clone(),
                                plan_sha256: digest.to_owned(),
                            })
                            .await
                        {
                            Ok(_) => wait_operation(state, &op_id).await,
                            Err(e) => Err(format!("Could not start update: {e:?}")),
                        },
                        None => Err("Incomplete update plan.".into()),
                    },
                    Err(e) => Err(format!("Could not plan update: {e:?}")),
                };
                match outcome {
                    Ok(()) => {
                        let _ = crate::inbox::clear(state, key).await;
                        let _ = crate::dashboard::notify_about(
                            state,
                            "updates",
                            NotificationLevel::Info,
                            format!("{} updated to {next}", app.name),
                            format!(
                                "{} was updated automatically from {} to {next}.",
                                app.name, app.version
                            ),
                        )
                        .await;
                    }
                    Err(reason) => {
                        let _ = crate::dashboard::condition(
                            state,
                            "updates",
                            &key,
                            NotificationLevel::Warning,
                            format!("Automatic update failed for {}", app.name),
                            reason,
                        )
                        .await;
                    }
                }
            }
        }
    }
}

/// Daily scheduled check for app updates (at 03:00 local time).
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            let Some((today, hour)) = local_date_hour(&state).await else {
                continue;
            };
            if hour != 3 {
                continue;
            }
            let ran = state
                .store
                .run(|conn| store::setting(conn, APP_UPDATES_RAN_ON))
                .await
                .ok()
                .flatten();
            if ran.as_deref() == Some(today.as_str()) {
                continue;
            }
            let day = today.clone();
            let _ = state
                .store
                .run(move |conn| store::set_setting(conn, APP_UPDATES_RAN_ON, Some(&day)))
                .await;
            run_scheduled_updates(&state).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{QueryFuture, SystemClient};
    use enzimos_server_protocol::{AppExpansion, InstalledApp};

    struct StubSystem {
        overview: AppsOverview,
        planned: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl SystemClient for StubSystem {
        fn call<'a>(&'a self, call: Call) -> QueryFuture<'a> {
            let result = match call {
                Call::Query { name, .. } if name == "apps" => {
                    Ok(serde_json::to_value(&self.overview).unwrap())
                }
                Call::Plan {
                    id,
                    operation,
                    params,
                    ..
                } if operation == "app-update" => {
                    self.planned
                        .lock()
                        .unwrap()
                        .push(params["id"].as_str().unwrap().to_owned());
                    Ok(json!({ "id": id, "planSha256": "abc123" }))
                }
                Call::Submit { .. } => Ok(json!({ "ok": true })),
                Call::Status { id } => Ok(json!({ "id": id, "state": "completed" })),
                _ => Ok(json!({})),
            };
            Box::pin(async move { result })
        }
    }

    fn sample_app(
        id: &str,
        policy: AppUpdatePolicy,
        update: Option<&str>,
        expansions: Vec<AppExpansion>,
        manual_migrations: bool,
    ) -> InstalledApp {
        InstalledApp {
            id: id.into(),
            name: id.to_uppercase(),
            version: "1.0.0".into(),
            status: "running".into(),
            has_first_password: None,
            first_password_added: None,
            waiting: None,
            web_url: None,
            web_port: None,
            plain_url: None,
            needs_https: None,
            dataset: format!("tank/app-{id}"),
            pool_destroyed: None,
            deleted_pool: None,
            gpu: false,
            coral: None,
            lan_address: None,
            storage: vec![],
            update: update.map(str::to_owned),
            needs_newer_server: None,
            withdrawn: None,
            update_expansions: expansions,
            manual_migrations,
            update_by_hand: None,
            update_policy: Some(policy),
            has_icon: true,
            advanced: None,
        }
    }

    #[tokio::test]
    async fn scheduled_updates_respect_policy_and_safety_guards() {
        let overview = AppsOverview {
            default_pool: None,
            default_pool_away: None,
            unavailable_pool: None,
            catalogue: vec![],
            catalogue_problem: None,
            catalogue_checking: false,
            catalogue_old_days: None,
            newer_apps: vec![],
            installed: vec![
                sample_app(
                    "off-app",
                    AppUpdatePolicy::Off,
                    Some("2.0.0"),
                    vec![],
                    false,
                ),
                sample_app(
                    "notify-app",
                    AppUpdatePolicy::Notify,
                    Some("2.0.0"),
                    vec![],
                    false,
                ),
                sample_app(
                    "guarded-app",
                    AppUpdatePolicy::Auto,
                    Some("2.0.0"),
                    vec![AppExpansion {
                        kind: "gpu".into(),
                        value: "optional".into(),
                    }],
                    false,
                ),
                sample_app(
                    "migration-app",
                    AppUpdatePolicy::Auto,
                    Some("2.0.0"),
                    vec![],
                    true,
                ),
                sample_app(
                    "auto-app",
                    AppUpdatePolicy::Auto,
                    Some("2.0.0"),
                    vec![],
                    false,
                ),
            ],
            smart_folders: vec![],
            plain_web_ports: false,
        };
        let planned = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let state = AppState::for_tests(None)
            .0
            .with_system(std::sync::Arc::new(StubSystem {
                overview,
                planned: planned.clone(),
            }));
        run_scheduled_updates(&state).await;

        assert_eq!(*planned.lock().unwrap(), vec!["auto-app".to_owned()]);
        let notifications = state
            .store
            .run(|db| store::notifications(db, 20))
            .await
            .unwrap();
        assert!(
            notifications
                .iter()
                .any(|n| n.title == "Update available for NOTIFY-APP")
        );
        assert!(!notifications.iter().any(|n| n.title.contains("OFF-APP")));
        assert!(
            crate::inbox::active(&state, "app-update:guarded-app")
                .await
                .unwrap()
        );
        assert!(
            crate::inbox::active(&state, "app-update:migration-app")
                .await
                .unwrap()
        );
        assert!(
            !crate::inbox::active(&state, "app-update:auto-app")
                .await
                .unwrap()
        );
        assert!(local_date_hour(&state).await.is_none());
    }
}
