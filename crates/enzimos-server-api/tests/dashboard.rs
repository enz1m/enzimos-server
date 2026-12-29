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
async fn disk_notices_track_valid_disk_identities() {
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
    forget_and_expect_reject_invalid_disk_ids().await;
}

#[tokio::test]
async fn pool_notices_survive_incomplete_reads_and_end_on_deletion() {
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

    system.set("storage", storage_json("degraded", None, None, None));
    check_pools(&state).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Error && n.title.contains("degraded"))
    );

    check_pools(&state).await.unwrap();
    assert!(events.try_recv().is_err());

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

    system.set("storage", storage_json("faulted", None, None, None));
    check_pools(&rebooted).await.unwrap();
    assert!(
        matches!(reboot_events.try_recv(), Ok(Update::Notification(n)) if n.title.contains("faulted"))
    );

    system.set(
        "storage",
        storage_json("degraded", Some("resilvering 10%"), None, None),
    );
    check_pools(&rebooted).await.unwrap();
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

    system.set(
        "storage",
        storage_json("online", None, Some("ok"), Some(200)),
    );
    check_pools(&rebooted).await.unwrap();
    assert!(
        matches!(reboot_events.try_recv(), Ok(Update::Notification(n)) if n.level == NotificationLevel::Success && n.title.contains("Scrub of tank succeeded"))
    );
    a_deleted_pool_takes_its_notice_along().await;
    incomplete_pool_inventory_never_retires_missing_pool_disks().await;
}

async fn a_deleted_pool_takes_its_notice_along() {
    use enzimos_server_api::dashboard::check_pools;

    let storage = |health: Option<&str>| {
        let pools = health.map(|health| {
            json!({
                "name": "tank", "kind": "zfs", "layout": "mirror", "health": health,
                "sizeBytes": 1000, "usedBytes": 100, "path": "/data/tank",
                "disks": [], "datasets": [], "replaceable": [], "checks": []
            })
        });
        json!({"disks": [], "shares": [], "imports": [], "pools": Vec::from_iter(pools)})
    };
    let system = FixedSystem::default().with("storage", storage(Some("unavailable")));
    let (state, _) = AppState::for_tests(None);
    let state = state.with_system(system.clone() as Arc<_>);
    let notices = || {
        state.store.run(|db| {
            Ok(db.query_row("SELECT count(*) FROM notifications", [], |r| {
                r.get::<_, i64>(0)
            })?)
        })
    };

    check_pools(&state).await.unwrap();
    assert_eq!(notices().await.unwrap(), 1);
    system.set("storage", storage(None));
    check_pools(&state).await.unwrap();
    assert_eq!(notices().await.unwrap(), 0);
    system.set("storage", storage(Some("online")));
    check_pools(&state).await.unwrap();
    assert_eq!(notices().await.unwrap(), 0);
}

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
        json!([
            disk("wwn-c1", "good", &[]),
            disk("wwn-c2", "good", &[]),
            disk("wwn-s1", "good", &[])
        ]),
    );
    system.set("storage", classic.clone());
    system.set("smart-pool-status", smart.clone());
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;

    check_disks(&state).await.unwrap();

    system.set("disks", json!([disk("wwn-c1", "good", &[])]));
    check_disks(&state).await.unwrap();
    let (_, active) = get(
        &state,
        "/api/v1/notifications?state=active",
        Some(&session.0),
    )
    .await;
    assert_eq!(
        active["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["active"] == true)
            .count(),
        2
    );

    system.set("smart-pool-status", json!(null));
    check_disks(&state).await.unwrap();
    let (_, active) = get(
        &state,
        "/api/v1/notifications?state=active",
        Some(&session.0),
    )
    .await;
    assert_eq!(
        active["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["active"] == true)
            .count(),
        2,
        "missing smart pool inventory must not retire smart pool missing-disk alert"
    );

    system.set("smart-pool-status", smart);
    system.set("storage", json!(null));
    check_disks(&state).await.unwrap();
    let (_, active) = get(
        &state,
        "/api/v1/notifications?state=active",
        Some(&session.0),
    )
    .await;
    assert_eq!(
        active["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["active"] == true)
            .count(),
        2,
        "missing classic storage inventory must not retire classic pool missing-disk alert"
    );
}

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

#[tokio::test]
async fn a_smart_pool_is_almost_full_when_one_protection_is() {
    let system = FixedSystem::default().with("disks", json!([]));
    system.set("storage", json!(null));
    let state = AppState::for_tests(None)
        .0
        .with_system(system.clone() as Arc<_>);
    let session = signed_in(&state).await;
    let titles = async |record: &str, safe: Value, parity: Value| {
        let protection = |name: &str, free: Value| json!({"protection": name, "usedBytes": 96, "freeBytes": free});
        system.set(
            "smart-pool-status",
            json!({"pools": [{"pool": "p", "recordState": record,
                "inventory": {"name": "home", "health": "ok", "members": []},
                "space": {"sizeBytes": 9000, "usedBytes": 192,
                    "protections": [protection("safe", safe), protection("parity", parity)]}}]}),
        );
        check_disks(&state).await.unwrap();
        let path = "/api/v1/notifications?state=active";
        let (_, active) = get(&state, path, Some(&session.0)).await;
        let items = active["items"].as_array().unwrap().clone();
        let titles = items.iter().filter(|i| i["active"] == true);
        titles
            .map(|i| i["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let full = ["Parity space in pool home is almost full (96%)"];
    let used = "enrolled";
    assert!(titles(used, json!(904), Value::Null).await.is_empty());
    assert_eq!(titles(used, json!(904), json!(4)).await, full);
    assert_eq!(titles(used, Value::Null, Value::Null).await, full);
    assert!(titles(used, json!(904), json!(904)).await.is_empty());
    assert_eq!(titles(used, json!(904), json!(4)).await, full);
    assert!(
        titles("destroyed", Value::Null, Value::Null)
            .await
            .is_empty()
    );
}
