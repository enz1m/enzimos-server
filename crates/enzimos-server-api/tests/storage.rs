//! Storage routes, the operation flow and account management, against a
//! fixture root service.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use enzimos_server_api::system::{Call, FixedSystem};
use enzimos_server_api::{AppState, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

#[derive(Clone, Default)]
struct Auth {
    cookie: String,
    csrf: String,
}

async fn send(
    state: &AppState,
    method: &str,
    path: &str,
    body: Option<Value>,
    auth: &Auth,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"));
    if !auth.cookie.is_empty() {
        req = req
            .header(header::COOKIE, &auth.cookie)
            .header("x-csrf-token", &auth.csrf);
    }
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let response = router(state.clone())
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let Some(cookie) = cookie {
        json["__cookie"] = cookie.into();
    }
    (status, json)
}

fn auth_of(reply: &Value) -> Auth {
    Auth {
        cookie: reply["__cookie"].as_str().unwrap().to_owned(),
        csrf: reply["session"]["csrfToken"].as_str().unwrap().to_owned(),
    }
}

async fn admin(state: &AppState) -> Auth {
    let (status, reply) = send(
        state,
        "POST",
        "/setup",
        Some(json!({"setupToken": "test-setup-code", "name": "anna", "password": PASSWORD})),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    auth_of(&reply)
}

fn fixture() -> (AppState, Arc<FixedSystem>) {
    let system = Arc::new(FixedSystem::default());
    let state = AppState::for_tests(None).0.with_system(system.clone());
    (state, system)
}

fn record(state: &str) -> Value {
    json!({"schema": 1, "id": "0123456789abcdef0123456789abcdef", "operation": "pool-create", "actor": "anna",
           "state": state, "progress": "", "plan": {"name": "tank"}, "planSha256": "ab", "result": null,
           "error": null, "createdAt": 1, "updatedAt": 1})
}

#[tokio::test]
async fn setup_creates_the_share_login() {
    let (state, system) = fixture();
    admin(&state).await;
    assert!(system.calls().contains(&Call::SetShareUser {
        name: "anna".into(),
        password: PASSWORD.into()
    }));
}

#[tokio::test]
async fn operations_are_for_administrators_and_carry_the_actor() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set("plan", record("planned"));
    system.set("submit", record("queued"));

    let request = json!({"operation": "pool-create", "params": {"kind": "zfs", "name": "tank"}});
    let (status, _) = send(
        &state,
        "POST",
        "/operations",
        Some(request.clone()),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = send(&state, "POST", "/operations", Some(request), &anna).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "planned");
    let Some(Call::Plan {
        operation,
        params,
        actor,
        id,
    }) = system
        .calls()
        .into_iter()
        .find(|c| matches!(c, Call::Plan { .. }))
    else {
        panic!("no plan call");
    };
    assert_eq!(
        (operation.as_str(), actor.as_str()),
        ("pool-create", "anna")
    );
    assert_eq!(params["name"], "tank");
    assert_eq!(id.len(), 32);

    let (status, body) = send(
        &state,
        "POST",
        "/operations/0123456789abcdef0123456789abcdef/submit",
        Some(json!({"planSha256": "ab"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "queued");

    // Only listed operations can be planned, and ids are checked.
    let (status, body) = send(
        &state,
        "POST",
        "/operations",
        Some(json!({"operation": "rm-rf", "params": {}})),
        &anna,
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("unknown-operation"))
    );
    let (status, _) = send(&state, "GET", "/operations/..%2f..%2fetc", None, &anna).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Members cannot plan anything.
    let (status, _) = send(
        &state,
        "POST",
        "/accounts",
        Some(json!({"name": "ben", "password": PASSWORD, "role": "member"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, reply) = send(
        &state,
        "POST",
        "/auth/login",
        Some(json!({"name": "ben", "password": PASSWORD})),
        &Auth::default(),
    )
    .await;
    let ben = auth_of(&reply);
    let (status, _) = send(
        &state,
        "POST",
        "/operations",
        Some(json!({"operation": "share-set", "params": {}})),
        &ben,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(&state, "GET", "/storage", None, &ben).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn refusals_keep_their_code() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set(
        "plan",
        json!("refused:plan-stale: /dev/disk/by-id/ata-X changed"),
    );
    let (status, body) = send(
        &state,
        "POST",
        "/operations",
        Some(json!({"operation": "pool-create", "params": {}})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "plan-stale");
    assert_eq!(body["message"], "/dev/disk/by-id/ata-X changed");
}

#[tokio::test]
async fn accounts_and_their_share_logins() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    let (status, _) = send(
        &state,
        "POST",
        "/accounts",
        Some(json!({"name": "ben", "password": PASSWORD, "role": "member"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(system.calls().contains(&Call::SetShareUser {
        name: "ben".into(),
        password: PASSWORD.into()
    }));
    let (status, _) = send(
        &state,
        "POST",
        "/accounts",
        Some(json!({"name": "ben", "password": PASSWORD, "role": "member"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, list) = send(&state, "GET", "/accounts", None, &anna).await;
    assert_eq!(list.as_array().unwrap().len(), 2);

    let new_password = "another long passphrase";
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/ben/password",
        Some(json!({"password": new_password})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(system.calls().contains(&Call::SetShareUser {
        name: "ben".into(),
        password: new_password.into()
    }));

    // A failed share login leaves the account working and says so.
    system.set("share-user", json!("refused:user-failed: smbpasswd failed"));
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/ben/password",
        Some(json!({"password": PASSWORD})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, notifications) = send(&state, "GET", "/notifications", None, &anna).await;
    assert_eq!(notifications[0]["title"], "Share sign-in not updated");
    system.set("share-user", Value::Null);

    let (status, body) = send(&state, "DELETE", "/accounts/anna", None, &anna).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("self"))
    );
    let (status, _) = send(&state, "DELETE", "/accounts/ben", None, &anna).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        system
            .calls()
            .contains(&Call::RemoveShareUser { name: "ben".into() })
    );
    let (status, _) = send(&state, "DELETE", "/accounts/ben", None, &anna).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
