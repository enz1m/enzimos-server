//! AI requests from a paired device through the server to a stand-in for the
//! inference service.

mod common;

use axum::Router;
use axum::routing::{get, post};
use common::Server;
use enzimos_server_client::{Error, Paired};
use enzimos_server_protocol::DeviceFeature;
use serde_json::{Value, json};

/// Answers like the inference service: a model list and a streamed reply.
fn inference(socket: &std::path::Path) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async { axum::Json(json!({"object": "list", "data": [{"id": "qwen-32b"}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(|body: axum::body::Bytes| async move {
                let request: Value = serde_json::from_slice(&body).unwrap();
                let question = request["messages"][0]["content"].as_str().unwrap_or_default().to_owned();
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"delta": {"content": format!("answer to {question}")}}]})
                    ),
                )
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    })
}

async fn pair(server: &Server, features: &[DeviceFeature]) -> Paired {
    let pairing = enzimos_server_client::start(
        "localhost",
        server.addr.port(),
        "anna",
        "correct horse battery",
        None,
        "laptop",
    )
    .await
    .unwrap();
    let (_, code) = server.pending_code().await;
    enzimos_server_client::finish(pairing, &code, features)
        .await
        .unwrap()
}

async fn chat(paired: &Paired) -> Result<String, Error> {
    use http_body_util::BodyExt;
    let response = paired
        .client()?
        .send(
            "POST",
            "/api/v1/device/ai/v1/chat/completions",
            Some(serde_json::to_vec(&json!({"model": "qwen-32b", "stream": true, "messages": [{"role": "user", "content": "two plus two"}]})).unwrap()),
        )
        .await?;
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body).into_owned();
    if status != 200 {
        let code = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default();
        return Err(Error::Refused { status, code });
    }
    Ok(text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completes_through_the_server_and_fails_without_falling_back() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("inference.sock");
    let service = inference(&socket);
    let server = Server::start_with_ai(Some(socket.clone())).await;

    let device = pair(&server, &[DeviceFeature::Ai]).await;
    assert_eq!(device.info.ai_models, ["qwen-32b"]);
    let reply = chat(&device).await.unwrap();
    assert!(reply.contains("answer to two plus two"), "{reply}");
    assert!(reply.contains("[DONE]"));
    let models: Value = device
        .client()
        .unwrap()
        .json("GET", "/api/v1/device/ai/v1/models", None::<&()>)
        .await
        .unwrap();
    assert_eq!(models["data"][0]["id"], "qwen-32b");

    // Administrators see a count, never the prompts.
    let list = server.devices().await;
    assert_eq!(list.devices[0].ai_requests_today, 1);

    // A device paired without AI is refused.
    let other = pair(&server, &[DeviceFeature::Files]).await;
    assert!(matches!(
        chat(&other).await,
        Err(Error::Refused { status: 403, .. })
    ));

    // When the service stops, the answer is an error, not another provider.
    service.abort();
    let _ = std::fs::remove_file(&socket);
    let failed = chat(&device).await;
    assert!(
        matches!(&failed, Err(Error::Refused { status: 503, code }) if code == "ai-unavailable"),
        "{failed:?}"
    );
}
