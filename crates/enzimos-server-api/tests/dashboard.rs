//! Dashboard data: disks from the root service, the disk-health watcher,
//! notifications and the event stream.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use enzimos_server_api::auth::COOKIE;
use enzimos_server_api::dashboard::{Update, check_disks, notify};
use enzimos_server_api::system::FixedSystem;
use enzimos_server_api::{AppState, router};
use enzimos_server_protocol::NotificationLevel;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn disk(id: &str, health: &str, notes: &[&str]) -> Value {
    json!({"name": "sda", "id": id, "model": "WDC WD40EFRX", "serial": "WD-1", "sizeBytes": 4000787030016u64,
           "rotational": true, "transport": "sata", "health": health, "healthNotes": notes})
}

async fn signed_in(state: &AppState) -> (String, String) {
    let response = router(state.clone())
        .oneshot(
            Request::post("/api/v1/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"setupToken": "test-setup-code", "name": "anna", "password": "correct horse battery"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    (
        cookie,
        body["session"]["csrfToken"].as_str().unwrap().to_owned(),
    )
}

async fn get(state: &AppState, path: &str, cookie: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::get(path);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    let response = router(state.clone())
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn disks_need_sign_in_and_come_from_the_root_service() {
    let system = FixedSystem::default().with("disks", json!([disk("wwn-1", "good", &[])]));
    let state = AppState::for_tests(None).0.with_system(system);
    assert_eq!(
        get(&state, "/api/v1/disks", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (cookie, _) = signed_in(&state).await;
    let (status, body) = get(&state, "/api/v1/disks", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["id"], "wwn-1");
    assert!(cookie.starts_with(COOKIE));
}

#[tokio::test]
async fn the_watcher_notifies_once_per_change() {
    let system = FixedSystem::default().with("disks", json!([disk("wwn-1", "good", &[])]));
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let count = |s: &AppState| {
        let s = s.clone();
        async move {
            s.store
                .run(|c| enzimos_server_api::store::notifications(c, 100))
                .await
                .unwrap()
        }
    };

    check_disks(&state).await.unwrap();
    assert!(
        count(&state).await.is_empty(),
        "a healthy new disk is recorded quietly"
    );

    system.set(
        "disks",
        json!([disk("wwn-1", "attention", &["12 reallocated sectors"])]),
    );
    check_disks(&state).await.unwrap();
    check_disks(&state).await.unwrap();
    let list = count(&state).await;
    assert_eq!(list.len(), 1, "no repeat while nothing changes");
    assert_eq!(list[0].level, NotificationLevel::Warning);
    assert!(
        list[0].title.contains("needs attention")
            && list[0].body.contains("12 reallocated sectors")
    );

    system.set(
        "disks",
        json!([disk("wwn-1", "attention", &["14 reallocated sectors"])]),
    );
    check_disks(&state).await.unwrap();
    let updated = count(&state).await;
    assert_eq!(updated.len(), 1);
    assert!(updated[0].body.contains("14 reallocated sectors"));

    system.set(
        "disks",
        json!([disk(
            "wwn-1",
            "failing",
            &["SMART reports the disk is failing"]
        )]),
    );
    check_disks(&state).await.unwrap();
    assert_eq!(count(&state).await[0].level, NotificationLevel::Error);

    system.set("disks", json!([disk("wwn-1", "good", &[])]));
    check_disks(&state).await.unwrap();
    assert_eq!(count(&state).await[0].level, NotificationLevel::Success);
}

#[tokio::test]
async fn notifications_list_newest_first_and_can_be_marked_read() {
    let state = AppState::for_tests(None).0;
    let (cookie, csrf) = signed_in(&state).await;
    let first = notify(&state, NotificationLevel::Info, "one".into(), "".into())
        .await
        .unwrap();
    notify(&state, NotificationLevel::Info, "two".into(), "".into())
        .await
        .unwrap();
    let (_, list) = get(&state, "/api/v1/notifications", Some(&cookie)).await;
    assert_eq!(
        (list[0]["title"].as_str(), list[1]["title"].as_str()),
        (Some("two"), Some("one"))
    );
    let response = router(state.clone())
        .oneshot(
            Request::post("/api/v1/notifications/read")
                .header(header::COOKIE, &cookie)
                .header("x-csrf-token", &csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"upTo": first.id}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let (_, list) = get(&state, "/api/v1/notifications", Some(&cookie)).await;
    assert_eq!(
        (list[0]["read"].as_bool(), list[1]["read"].as_bool()),
        (Some(false), Some(true))
    );
}

#[tokio::test]
async fn the_event_stream_carries_stats_and_notifications() {
    let state = AppState::for_tests(None).0;
    let (cookie, _) = signed_in(&state).await;
    let response = router(state.clone())
        .oneshot(
            Request::get("/api/v1/events")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut body = response.into_body();

    let stats = enzimos_server_protocol::SystemStats {
        hostname: "tower".into(),
        uptime_seconds: 1,
        load: [0.0; 3],
        cpu_count: 4,
        cpu_percent: 12.5,
        memory_total_bytes: 1,
        memory_available_bytes: 1,
        network: vec![],
    };
    state.updates.send(Update::Stats(stats)).unwrap();
    notify(
        &state,
        NotificationLevel::Warning,
        "Disk needs attention".into(),
        "".into(),
    )
    .await
    .unwrap();

    let mut text = String::new();
    while !(text.contains("event: stats") && text.contains("event: notification")) {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Ok(data) = frame.into_data() {
            text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    assert!(
        text.contains("\"cpuPercent\":12.5") && text.contains("Disk needs attention"),
        "{text}"
    );
}

#[tokio::test]
async fn cache_inventory_flapping_does_not_repeat_a_wear_alert() {
    let inventory = json!({"pools":[{"inventory":{"name":"media","members":[
        {"disk":{"id":"ssd"},"records_guid":"new"}],
        "cacheAttachments":[{"homeId":"documents","cacheMembers":["new"]}]}}]});
    for available in [true, false] {
        let system =
            FixedSystem::default().with("disks", json!([disk("ssd", "attention", &["95% used"])]));
        let state = AppState::for_tests(None)
            .0
            .with_system(system.clone() as Arc<_>);
        for present in [available, true, false, true] {
            system.set(
                "smart-pool-status",
                if present {
                    inventory.clone()
                } else {
                    json!(null)
                },
            );
            check_disks(&state).await.unwrap();
        }
        let list = state
            .store
            .run(|c| enzimos_server_api::store::notifications(c, 100))
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].body.contains("home documents"), available);
        system.set("disks", json!([disk("ssd", "attention", &["96% used"])]));
        check_disks(&state).await.unwrap();
        assert_eq!(
            state
                .store
                .run(|c| enzimos_server_api::store::notifications(c, 100))
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

async fn mark(state: &AppState, session: &(String, String), path: &str) -> StatusCode {
    router(state.clone())
        .oneshot(
            Request::post(format!("/api/v1/notifications/{path}"))
                .header(header::COOKIE, &session.0)
                .header("x-csrf-token", &session.1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn inbox_pins_active_disks_and_reopens_a_dismissed_escalation() {
    let system = FixedSystem::default().with(
        "disks",
        json!([disk("wwn-1", "attention", &["2 unstable sectors"])]),
    );
    let state = AppState::for_tests(None).0.with_system(system.clone());
    let session = signed_in(&state).await;
    let cookie = Some(session.0.as_str());
    check_disks(&state).await.unwrap();
    notify(&state, NotificationLevel::Info, "Routine".into(), "".into())
        .await
        .unwrap();
    let summary = "/api/v1/notifications/summary";
    let (_, page) = get(&state, "/api/v1/notifications?state=active&limit=1", cookie).await;
    assert_eq!(page["unread"], 2);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let note = &page["items"][0];
    assert_eq!(note["severity"], "critical");
    assert_eq!(note["pinned"], true);
    assert_eq!(note["category"], "disks");
    let id = note["id"].as_str().unwrap();
    assert_eq!(
        mark(&state, &session, &format!("{id}/dismiss")).await,
        StatusCode::NO_CONTENT
    );
    check_disks(&state).await.unwrap();
    assert_eq!(
        get(&state, summary, cookie).await.1,
        json!({"unread":1,"pinned":0})
    );
    system.set(
        "disks",
        json!([disk("wwn-1", "failing", &["SMART failure"])]),
    );
    check_disks(&state).await.unwrap();
    assert_eq!(
        get(&state, summary, cookie).await.1,
        json!({"unread":2,"pinned":1})
    );
    assert_eq!(
        mark(&state, &session, &format!("{id}/read")).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&state, summary, cookie).await.1,
        json!({"unread":1,"pinned":1})
    );
    system.set("disks", json!([disk("wwn-1", "good", &[])]));
    check_disks(&state).await.unwrap();
    assert_eq!(
        mark(&state, &session, "read-all").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&state, summary, cookie).await.1,
        json!({"unread":0,"pinned":0})
    );
}

#[tokio::test]
async fn inbox_uses_session_permissions_for_lists_counts_and_writes() {
    use enzimos_server_api::{dashboard::notify_about, store};
    use enzimos_server_protocol::Role;
    use sha2::{Digest, Sha256};
    let state = AppState::for_tests(None).0;
    let admin = signed_in(&state).await;
    let now = state.now();
    state
        .store
        .run(move |db| {
            let id = store::insert_account(db, "viewer", Role::Admin, "", now)?;
            store::insert_session(
                db,
                &Sha256::digest(b"viewer").into(),
                id,
                "token",
                now,
                "local",
            )?;
            db.execute(
                "UPDATE sessions SET oidc_role='member' WHERE account_id=?",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let member = (format!("{COOKIE}=viewer"), "token".to_string());
    let private = notify(&state, NotificationLevel::Info, "Private".into(), "".into())
        .await
        .unwrap();
    notify_about(
        &state,
        "apps",
        NotificationLevel::Info,
        "App".into(),
        "".into(),
    )
    .await
    .unwrap();
    let (_, page) = get(&state, "/api/v1/notifications?state=all", Some(&member.0)).await;
    assert_eq!(page["unread"], 1);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        mark(&state, &member, &format!("{}/dismiss", private.id)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        mark(&state, &member, "read-all").await,
        StatusCode::NO_CONTENT
    );
    let summary = "/api/v1/notifications/summary";
    assert_eq!(get(&state, summary, Some(&member.0)).await.1["unread"], 0);
    assert_eq!(get(&state, summary, Some(&admin.0)).await.1["unread"], 2);
    assert_eq!(
        get(&state, "/api/v1/activity", Some(&member.0)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&state, "/api/v1/activity?limit=1", Some(&admin.0))
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
