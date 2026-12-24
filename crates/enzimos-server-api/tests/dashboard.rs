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
    // A new pool of the same name isn't "healthy again".
    system.set("storage", storage(Some("online")));
    check_pools(&state).await.unwrap();
    assert_eq!(notices().await.unwrap(), 0);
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

    // Disconnect one Smart pool disk and one Classic pool disk.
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

    // Smart pool inventory becomes unavailable while Classic storage still succeeds.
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

    // Classic storage becomes unavailable while Smart pool inventory succeeds.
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

#[tokio::test]
async fn pools_at_a_glance_are_sent_only_when_they_change() {
    use enzimos_server_protocol::PoolState;
    let storage = |used: u64, health: &str| {
        let pool = |name: &str, health: &str, locked: bool, size: u64| {
            json!({
                "name": name, "kind": "zfs", "layout": "mirror", "health": health,
                "sizeBytes": size, "usedBytes": used, "path": "", "disks": [], "datasets": [],
                "replaceable": [], "checks": [], "locked": locked
            })
        };
        json!({
            "disks": [], "shares": [], "imports": [],
            "pools": [pool("vault", "online", true, 0), pool("tank", health, false, 1000)]
        })
    };
    let system = FixedSystem::default().with("disks", json!([]));
    system.set("storage", storage(600, "online"));
    let (state, _) = AppState::for_tests(None);
    let state = state.with_system(system.clone() as Arc<_>);
    let mut events = state.updates.subscribe();
    let mut sent = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|update| match update {
                Update::Pools(pools) => Some(pools),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    check_disks(&state).await.unwrap();
    let first = sent().pop().unwrap();
    let seen: Vec<_> = first
        .iter()
        .map(|p| (p.name.as_str(), p.used_percent, p.state))
        .collect();
    assert_eq!(
        seen,
        [
            ("tank", Some(60), PoolState::Good),
            ("vault", None, PoolState::Locked)
        ]
    );

    system.set("storage", storage(601, "online"));
    check_disks(&state).await.unwrap();
    assert!(sent().is_empty());

    system.set("storage", storage(601, "degraded"));
    check_disks(&state).await.unwrap();
    assert_eq!(sent()[0][0].state, PoolState::Problem);
}
