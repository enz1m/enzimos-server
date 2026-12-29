//! Apps reach the server's AI with their own token.

use std::sync::Arc;

use axum::routing::post;
use enzimos_server_api::AppState;
use enzimos_server_api::system::FixedSystem;
use serde_json::json;
use sha2::Digest;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apps_use_their_own_token() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("inference.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let inference = axum::Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                axum::Json(json!({"choices": [{"message": {"content": "hello app"}}]}))
            }),
        )
        .route("/v1/config/apply", post(|| async { axum::Json(json!({})) }));
    tokio::spawn(async move { axum::serve(listener, inference).await.unwrap() });

    let digest: String = sha2::Sha256::digest(b"app-token")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let system = Arc::new(FixedSystem::default());
    system.set("app-ai-tokens", json!({ "open-webui": digest }));
    let (state, time) = AppState::for_tests(None);
    let state = state.with_system(system.clone()).with_ai(socket);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, enzimos_server_api::ai::app_service(state))
            .await
            .unwrap()
    });

    let ask = |token: &'static str| async move {
        use http_body_util::BodyExt;
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
                .await
                .unwrap();
        tokio::spawn(connection);
        let request = hyper::Request::post("/v1/chat/completions")
            .header("host", "host.docker.internal")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(http_body_util::Full::new(bytes::Bytes::from_static(
                b"{\"messages\":[]}",
            )))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    let (status, body) = ask("app-token").await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("hello app"));
    assert_eq!(ask("another-token").await.0, 401);

    system.set("app-ai-tokens", json!({}));
    time.fetch_add(10, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(ask("app-token").await.0, 401);
}
