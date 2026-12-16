//! Apps: the catalogue, installed apps, their icons and logs. Changes go
//! through the operations in `storage.rs` (`app-install`, ...).

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use enzimos_server_protocol::{AppDetails, AppsOverview};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::Admin;
use crate::error::{Error, Result};
use crate::system::Call;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/apps", get(overview))
        .route("/apps/{id}/details", get(details))
        .route("/apps/{id}/icon", get(icon))
        .route("/apps/{id}/logs", get(logs))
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

async fn query(state: &AppState, name: &str, params: Value) -> Result<Value> {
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
    let answer = query(&state, "apps", json!({ "refresh": q.refresh })).await?;
    Ok(Json(
        serde_json::from_value(answer).map_err(Error::internal)?,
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
    _admin: Admin,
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
