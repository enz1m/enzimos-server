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

#[tokio::test]
async fn smart_pool_paused_alerts_dedups_realerts_and_resolves() {
    use enzimos_server_api::dashboard::STORAGE_REALERT_INTERVAL;
    use std::sync::atomic::Ordering;

    let healthy = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "parityHealth": "ok",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok"
            }
        }]
    });
    let paused = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "needsDecision",
            "decision": {
                "poolName": "home",
                "expected": [
                    {"state": "missing", "expected": {"disk": {"model": "DriveOne", "serial": "S1"}}},
                    {"state": "missing", "expected": {"disk": {"model": "DriveTwo", "serial": "S2"}}}
                ]
            }
        }]
    });

    let system = FixedSystem::default().with("disks", json!([disk("wwn-1", "good", &[])]));
    system.set("smart-pool-status", healthy.clone());
    let (state, clock) = AppState::for_tests(None);
    let state = state.with_system(system.clone() as Arc<_>);
    let mut events = state.updates.subscribe();

    check_disks(&state).await.unwrap();
    assert!(
        state
            .store
            .run(|c| enzimos_server_api::store::notifications(c, 50))
            .await
            .unwrap()
            .is_empty()
    );

    // Transition to needsDecision (no inventory key).
    system.set("smart-pool-status", paused);
    check_disks(&state).await.unwrap();
    let notes = state
        .store
        .run(|c| enzimos_server_api::store::notifications(c, 50))
        .await
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].level, NotificationLevel::Error);
    assert!(notes[0].title.contains("home") && notes[0].title.contains("access paused"));
    assert!(notes[0].body.contains("2 disks are missing"));
    assert!(matches!(events.try_recv(), Ok(Update::Notification(_))));

    // Polling again within the cooldown does not spam.
    clock.fetch_add(60, Ordering::SeqCst);
    check_disks(&state).await.unwrap();
    assert!(events.try_recv().is_err());

    // After the re-alert interval, an unresolved incident re-alerts without duplicating inbox rows.
    clock.fetch_add(STORAGE_REALERT_INTERVAL, Ordering::SeqCst);
    check_disks(&state).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Update::Notification(_))));
    let notes = state
        .store
        .run(|c| enzimos_server_api::store::notifications(c, 50))
        .await
        .unwrap();
    assert_eq!(notes.len(), 1);

    // Recovery resolves the condition and emits a Success notice.
    system.set("smart-pool-status", healthy);
    check_disks(&state).await.unwrap();
    let notes = state
        .store
        .run(|c| enzimos_server_api::store::notifications(c, 50))
        .await
        .unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].level, NotificationLevel::Success);
    assert!(notes[0].title.contains("healthy again"));
}

#[tokio::test]
async fn disappeared_disk_alerts_and_resolves_when_reconnected() {
    let pool_storage = json!({
        "disks": [],
        "shares": [],
        "imports": [],
        "pools": [{
            "name": "tank",
            "kind": "zfs",
            "layout": "mirror",
            "health": "online",
            "sizeBytes": 1000,
            "usedBytes": 100,
            "path": "/data/tank",
            "disks": ["wwn-1", "wwn-2"],
            "datasets": [],
            "replaceable": [],
            "checks": []
        }]
    });
    let system = FixedSystem::default().with(
        "disks",
        json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[])]),
    );
    system.set("storage", pool_storage);
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;

    check_disks(&state).await.unwrap();
    assert!(
        state
            .store
            .run(|c| enzimos_server_api::store::notifications(c, 50))
            .await
            .unwrap()
            .is_empty()
    );

    // Hot-remove wwn-2.
    system.set("disks", json!([disk("wwn-1", "good", &[])]));
    check_disks(&state).await.unwrap();
    check_disks(&state).await.unwrap();
    let (_, active) = get(
        &state,
        "/api/v1/notifications?state=active",
        Some(&session.0),
    )
    .await;
    let items = active["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["severity"], "critical");
    assert_eq!(items[0]["category"], "disks");
    assert!(items[0]["title"].as_str().unwrap().contains("disconnected"));

    // Reconnect wwn-2 -> resolved notice.
    system.set(
        "disks",
        json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[])]),
    );
    check_disks(&state).await.unwrap();
    let (_, active) = get(
        &state,
        "/api/v1/notifications?state=active",
        Some(&session.0),
    )
    .await;
    assert!(
        active["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["active"] == false)
    );
    let notes = state
        .store
        .run(|c| enzimos_server_api::store::notifications(c, 50))
        .await
        .unwrap();
    assert_eq!(notes[0].level, NotificationLevel::Success);
    assert!(notes[0].title.contains("connected again"));
}

#[tokio::test]
async fn classic_pool_degraded_faulted_rebuild_scrub_and_reboot_persistence() {
    use enzimos_server_api::dashboard::{STORAGE_REALERT_INTERVAL, check_pools};
    use std::sync::atomic::Ordering;

    let storage_json = |health: &str,
                        activity: Option<&str>,
                        scrub_result: Option<&str>,
                        finished: Option<i64>| {
        json!({
            "disks": [],
            "shares": [],
            "imports": [],
            "pools": [{
                "name": "tank",
                "kind": "zfs",
                "layout": "mirror",
                "health": health,
                "sizeBytes": 1000,
                "usedBytes": 100,
                "path": "/data/tank",
                "disks": ["wwn-1", "wwn-2"],
                "datasets": [],
                "replaceable": if health == "degraded" { json!(["wwn-2"]) } else { json!([]) },
                "activity": activity,
                "checks": if let Some(res) = scrub_result {
                    json!([{
                        "kind": "scrub",
                        "schedule": "monthly",
                        "running": false,
                        "lastStarted": finished.map(|f| f - 10),
                        "lastFinished": finished,
                        "lastResult": res,
                        "detail": if res == "failed" { "2 checksum errors" } else { "" },
                        "nextDue": null
                    }])
                } else {
                    json!([])
                }
            }]
        })
    };

    let system = FixedSystem::default().with("storage", storage_json("online", None, None, None));
    let (state, clock) = AppState::for_tests(None);
    let state = state.with_system(system.clone() as Arc<_>);
    let mut events = state.updates.subscribe();

    check_pools(&state).await.unwrap();
    assert!(events.try_recv().is_err());

    // Degrade the mirror.
    system.set("storage", storage_json("degraded", None, None, None));
    check_pools(&state).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Error && n.title.contains("degraded"))
    );

    // Repeated poll does not spam.
    check_pools(&state).await.unwrap();
    assert!(events.try_recv().is_err());

    // Simulate restart/reboot while still degraded: same persistent store, fresh state.
    let (mut rebooted, reboot_clock) = AppState::for_tests(None);
    rebooted.store = state.store.clone();
    reboot_clock.store(
        clock.load(Ordering::SeqCst) + STORAGE_REALERT_INTERVAL,
        Ordering::SeqCst,
    );
    let rebooted = rebooted.with_system(system.clone() as Arc<_>);
    let mut reboot_events = rebooted.updates.subscribe();
    check_pools(&rebooted).await.unwrap();
    assert!(
        matches!(reboot_events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Error)
    );

    // Escalation to faulted updates and notifies immediately.
    system.set("storage", storage_json("faulted", None, None, None));
    check_pools(&rebooted).await.unwrap();
    assert!(
        matches!(reboot_events.try_recv(), Ok(Update::Notification(n)) if n.title.contains("faulted"))
    );

    // Rebuild starts and ticks progress without spamming, then finishes.
    system.set(
        "storage",
        storage_json("degraded", Some("resilvering 10%"), None, None),
    );
    check_pools(&rebooted).await.unwrap();
    // 1 for faulted->degraded update + 1 for rebuild started
    let _ = reboot_events.try_recv();
    let _ = reboot_events.try_recv();
    system.set(
        "storage",
        storage_json("degraded", Some("resilvering 60%"), None, None),
    );
    check_pools(&rebooted).await.unwrap();
    assert!(
        reboot_events.try_recv().is_err(),
        "rebuild progress must not spam"
    );

    // Pool returns online and rebuild finishes -> resolved notices.
    system.set(
        "storage",
        storage_json("online", None, Some("failed"), Some(100)),
    );
    check_pools(&rebooted).await.unwrap();
    let mut titles = Vec::new();
    while let Ok(Update::Notification(n)) = reboot_events.try_recv() {
        titles.push((n.level, n.title));
    }
    assert!(
        titles
            .iter()
            .any(|(l, t)| *l == NotificationLevel::Success && t.contains("healthy again")),
        "{titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|(l, t)| *l == NotificationLevel::Success && t.contains("rebuild finished")),
        "{titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|(l, t)| *l == NotificationLevel::Error && t.contains("Scrub of tank failed")),
        "{titles:?}"
    );

    // Subsequent clean scrub resolves the failed scrub condition.
    system.set(
        "storage",
        storage_json("online", None, Some("ok"), Some(200)),
    );
    check_pools(&rebooted).await.unwrap();
    assert!(
        matches!(reboot_events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Success && n.title.contains("Scrub of tank succeeded"))
    );
}

#[tokio::test]
async fn standalone_usb_disks_ignored_replaced_retired_and_forget_clears_baseline() {
    let usb = json!({
        "name": "sdb", "id": "usb-1", "model": "Flash Drive", "serial": "U1",
        "sizeBytes": 64000000000u64, "rotational": false, "transport": "usb",
        "health": "good", "healthNotes": []
    });
    let pool_with = |members: &[&str]| json!({
        "disks": [],
        "shares": [],
        "imports": [],
        "pools": [{
            "name": "tank",
            "kind": "zfs",
            "layout": "mirror",
            "health": "online",
            "sizeBytes": 1000,
            "usedBytes": 100,
            "path": "/data/tank",
            "disks": members,
            "datasets": [],
            "replaceable": [],
            "checks": []
        }]
    });

    let system = FixedSystem::default()
        .with("disks", json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[]), usb.clone()]));
    system.set("storage", pool_with(&["wwn-1", "wwn-2"]));
    system.set("smart-pool-status", json!({"pools": []}));
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;

    check_disks(&state).await.unwrap();

    // Unplugging standalone USB disk does not alert.
    system.set("disks", json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[])]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert!(active["items"].as_array().unwrap().is_empty());

    // Opting in the USB disk makes disconnecting it alert, and Forget clears both incident and baseline.
    system.set("disks", json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[]), usb]));
    let resp = router(state.clone())
        .oneshot(
            Request::post("/api/v1/disks/usb-1/expect")
                .header(header::COOKIE, &session.0)
                .header("x-csrf-token", &session.1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"expected": true}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    system.set("disks", json!([disk("wwn-1", "good", &[]), disk("wwn-2", "good", &[])]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert_eq!(active["items"].as_array().unwrap().len(), 1);

    let forget = router(state.clone())
        .oneshot(
            Request::post("/api/v1/disks/usb-1/forget")
                .header(header::COOKIE, &session.0)
                .header("x-csrf-token", &session.1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forget.status(), StatusCode::OK);
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert!(active["items"].as_array().unwrap().iter().all(|i| i["active"] == false));

    // Replacing a failed pool member retires the old ID and clears its missing incident.
    system.set("disks", json!([disk("wwn-1", "good", &[])]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert_eq!(
        active["items"].as_array().unwrap().iter().filter(|i| i["active"] == true).count(),
        1
    );

    // A pool still needs the missing member, so it can't be forgotten.
    assert_eq!(active["items"][0]["missing_disk"], "wwn-2");
    let forget = router(state.clone())
        .oneshot(
            Request::post("/api/v1/disks/wwn-2/forget")
                .header(header::COOKIE, &session.0)
                .header("x-csrf-token", &session.1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forget.status(), StatusCode::CONFLICT);

    system.set("disks", json!([disk("wwn-1", "good", &[]), disk("wwn-3", "good", &[])]));
    system.set("storage", pool_with(&["wwn-1", "wwn-3"]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert!(active["items"].as_array().unwrap().iter().all(|i| i["active"] == false));
}

#[tokio::test]
async fn changing_smart_counters_update_inbox_silently_without_bypassing_cooldown() {
    use enzimos_server_api::dashboard::STORAGE_REALERT_INTERVAL;
    use std::sync::atomic::Ordering;

    let system = FixedSystem::default().with(
        "disks",
        json!([disk("wwn-1", "attention", &["12 reallocated sectors"])]),
    );
    let (state, clock) = AppState::for_tests(None);
    let state = state.with_system(system.clone() as Arc<_>);
    let mut events = state.updates.subscribe();

    // First detection notifies immediately.
    check_disks(&state).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Update::Notification(n)) if n.body.contains("12 reallocated sectors")));

    // Counter ticks within cooldown update the inbox silently without dispatching a new alert.
    clock.fetch_add(15, Ordering::SeqCst);
    system.set("disks", json!([disk("wwn-1", "attention", &["13 reallocated sectors"])]));
    check_disks(&state).await.unwrap();
    assert!(events.try_recv().is_err(), "counter bump must not bypass cooldown");
    let notes = state.store.run(|c| enzimos_server_api::store::notifications(c, 10)).await.unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].body.contains("13 reallocated sectors"));

    // Reminder fires based on last-dispatched timestamp, not the silent update timestamp.
    clock.fetch_add(STORAGE_REALERT_INTERVAL - 15, Ordering::SeqCst);
    check_disks(&state).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Warning));

    // Escalation from Attention to Failing dispatches immediately even inside cooldown.
    clock.fetch_add(15, Ordering::SeqCst);
    system.set("disks", json!([disk("wwn-1", "failing", &["SMART failure"])]));
    check_disks(&state).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Error));
}

#[tokio::test]
async fn smart_pool_name_keys_migrate_to_id_and_locked_pool_keeps_rebuild_unknown() {
    let rebuilding = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "degraded",
                "parityHealth": "degraded",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok",
                "paritySetStatus": [{"rebuilding": true}],
                "members": [{"disk": {"id": "wwn-1"}}]
            }
        }]
    });
    let locked = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "locked"
        }]
    });
    let finished = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "parityHealth": "ok",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok",
                "paritySetStatus": [{"rebuilding": false}],
                "members": [{"disk": {"id": "wwn-1"}}]
            }
        }]
    });

    let system = FixedSystem::default()
        .with("disks", json!([disk("wwn-1", "good", &[])]));
    system.set("smart-pool-status", rebuilding);
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;

    // Seed a legacy name-based incident before running check_disks.
    state
        .store
        .run(|db| {
            let n = enzimos_server_api::store::insert_notification(
                db,
                100,
                NotificationLevel::Warning,
                "Smart pool home is degraded",
                "Legacy alert",
            )?;
            db.execute(
                "UPDATE notifications SET category='storage', condition='smart:home' WHERE id=?",
                [n.id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    // Exactly 2 active incidents: migrated smart:sp-1 (no duplicate!) and rebuild:smart:sp-1.
    assert_eq!(active["items"].as_array().unwrap().len(), 2);

    // Locking the pool (inventory missing) must not falsely announce rebuild completion.
    let mut events = state.updates.subscribe();
    system.set("smart-pool-status", locked);
    check_disks(&state).await.unwrap();
    while let Ok(Update::Notification(n)) = events.try_recv() {
        assert!(!n.title.contains("rebuild finished"), "unexpected rebuild finish: {}", n.title);
    }

    // Unlocking with confirmed rebuilding=false announces rebuild completion.
    system.set("smart-pool-status", finished);
    check_disks(&state).await.unwrap();
    let mut saw_finished = false;
    while let Ok(Update::Notification(n)) = events.try_recv() {
        if n.level == NotificationLevel::Success && n.title.contains("rebuild finished") {
            saw_finished = true;
        }
    }
    assert!(saw_finished, "confirmed rebuild completion should notify");
}

#[tokio::test]
async fn incomplete_pool_inventory_never_retires_missing_pool_disks() {
    let classic = json!({
        "disks": [],
        "shares": [],
        "imports": [],
        "pools": [{
            "name": "tank",
            "kind": "zfs",
            "layout": "mirror",
            "health": "online",
            "sizeBytes": 1000,
            "usedBytes": 100,
            "path": "/data/tank",
            "disks": ["wwn-c1", "wwn-c2"],
            "datasets": [],
            "replaceable": [],
            "checks": []
        }]
    });
    let smart = json!({
        "pools": [{
            "pool": "sp-1",
            "recordState": "enrolled",
            "inventory": {
                "name": "home",
                "health": "ok",
                "parityHealth": "ok",
                "fastMirrorHealth": "ok",
                "cacheHealth": "ok",
                "members": [{"disk": {"id": "wwn-s1"}}]
            }
        }]
    });

    let system = FixedSystem::default().with(
        "disks",
        json!([disk("wwn-c1", "good", &[]), disk("wwn-c2", "good", &[]), disk("wwn-s1", "good", &[])]),
    );
    system.set("storage", classic.clone());
    system.set("smart-pool-status", smart.clone());
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;

    check_disks(&state).await.unwrap();

    // Disconnect one Smart pool disk and one Classic pool disk.
    system.set("disks", json!([disk("wwn-c1", "good", &[])]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert_eq!(
        active["items"].as_array().unwrap().iter().filter(|i| i["active"] == true).count(),
        2
    );

    // Smart pool inventory becomes unavailable while Classic storage still succeeds.
    system.set("smart-pool-status", json!(null));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert_eq!(
        active["items"].as_array().unwrap().iter().filter(|i| i["active"] == true).count(),
        2,
        "missing smart pool inventory must not retire smart pool missing-disk alert"
    );

    // Classic storage becomes unavailable while Smart pool inventory succeeds.
    system.set("smart-pool-status", smart);
    system.set("storage", json!(null));
    check_disks(&state).await.unwrap();
    let (_, active) = get(&state, "/api/v1/notifications?state=active", Some(&session.0)).await;
    assert_eq!(
        active["items"].as_array().unwrap().iter().filter(|i| i["active"] == true).count(),
        2,
        "missing classic storage inventory must not retire classic pool missing-disk alert"
    );
}

#[tokio::test]
async fn forget_and_expect_reject_invalid_disk_ids() {
    let state = AppState::for_tests(None).0;
    let session = signed_in(&state).await;
    let too_long = "a".repeat(201);
    for bad in [too_long.as_str(), "wwn*1", "wwn%3F1", "wwn[1]", "bad%20id"] {
        let forget = router(state.clone())
            .oneshot(
                Request::post(format!("/api/v1/disks/{bad}/forget"))
                    .header(header::COOKIE, &session.0)
                    .header("x-csrf-token", &session.1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(forget.status(), StatusCode::BAD_REQUEST, "forget {bad}");

        let expect = router(state.clone())
            .oneshot(
                Request::post(format!("/api/v1/disks/{bad}/expect"))
                    .header(header::COOKIE, &session.0)
                    .header("x-csrf-token", &session.1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"expected": true}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(expect.status(), StatusCode::BAD_REQUEST, "expect {bad}");
    }
}
