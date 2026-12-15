//! The enzimOS Server API: routes, the static web UI and their shared state.

use std::path::PathBuf;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use enzimos_server_protocol::{API_PREFIX, ApiError, Health};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

/// Settings the router needs at startup.
#[derive(Debug, Clone)]
pub struct Config {
    /// The built web UI (`index.html` and its assets). Without one the API
    /// still answers and every other path returns 404.
    pub ui_dir: Option<PathBuf>,
}

/// Builds the complete router: API routes first, then the web UI.
pub fn router(config: &Config) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .fallback(api_not_found);
    let mut app = Router::new().nest(API_PREFIX, api);
    if let Some(dir) = &config.ui_dir {
        // Client-side routes resolve to index.html; real assets are served as files.
        let index = ServeFile::new(dir.join("index.html"));
        app = app.fallback_service(ServeDir::new(dir).fallback(index));
    }
    app.layer(SetResponseHeaderLayer::overriding(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ))
    .layer(SetResponseHeaderLayer::overriding(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    ))
    .layer(SetResponseHeaderLayer::overriding(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    ))
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    })
}

async fn api_not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not-found", "no such API route")
}

/// An error response in the API's JSON shape.
pub fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(ApiError {
            code: code.into(),
            message: message.into(),
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn get_path(app: Router, path: &str) -> (StatusCode, Vec<u8>) {
        let response = app
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        (
            status,
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
    }

    #[tokio::test]
    async fn health_answers_without_ui() {
        let (status, body) = get_path(router(&Config { ui_dir: None }), "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        let health: Health = serde_json::from_slice(&body).unwrap();
        assert_eq!(health.status, "ok");
    }

    #[tokio::test]
    async fn unknown_api_route_is_json_404() {
        let (status, body) = get_path(router(&Config { ui_dir: None }), "/api/v1/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let error: ApiError = serde_json::from_slice(&body).unwrap();
        assert_eq!(error.code, "not-found");
    }

    #[tokio::test]
    async fn client_routes_fall_back_to_index() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<!DOCTYPE html>ui").unwrap();
        let app = router(&Config {
            ui_dir: Some(dir.path().into()),
        });
        let (status, body) = get_path(app, "/storage/pools").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"<!DOCTYPE html>ui");
    }
}
