//! Apps: the catalogue, installed apps, their icons and logs. Changes go
//! through the operations in `storage.rs` (`app-install`, ...).

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use enzimos_server_protocol::{AppDetails, AppsOverview, RunningApp};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{Admin, SignedIn};
use crate::error::{Error, Result};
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
    Ok(Json(
        overview
            .installed
            .into_iter()
            .map(|a| RunningApp {
                id: a.id,
                name: a.name,
                status: a.status,
                web_url: a.web_url,
                has_icon: a.has_icon,
            })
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

/// `GET /api/v1/apps/{id}/screenshots/{index}`: one of the catalogue's
/// screenshots of the app.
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
