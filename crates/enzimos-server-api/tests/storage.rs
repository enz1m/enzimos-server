//! Storage routes, the operation flow and account management, against a fixture root service.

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
async fn setup_finishes_once_even_after_disconnect() {
    a_setup_whose_request_goes_away_still_finishes().await;
    let (state, system) = fixture();
    admin(&state).await;
    // Without this the API could later write itself a fresh console code
    // and restore a backup with root's help.
    for _ in 0..100 {
        if system.calls().contains(&Call::CloseSetup) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("setup was not closed: {:?}", system.calls());
}

#[tokio::test]
async fn operations_are_for_administrators_and_carry_the_actor() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set("plan", record("planned"));
    system.set("status", record("planned"));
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
    for (method, path) in [
        ("POST", "/settings/factory-reset"),
        ("POST", "/settings/ups/test"),
        ("PUT", "/updates/install-at"),
        ("DELETE", "/updates/install-at"),
    ] {
        assert_eq!(
            send(&state, method, path, Some(json!({})), &ben).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        send(
            &state,
            "PUT",
            "/settings/locale",
            Some(json!({"locale":"bn"})),
            &ben
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(send(&state, "GET", "/session", None, &anna).await.1["locale"].is_null());
    let (status, _) = send(
        &state,
        "POST",
        "/operations",
        Some(json!({"operation": "share-set", "params": {}})),
        &ben,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for auth in [
        &ben,
        &Auth {
            cookie: anna.cookie.clone(),
            csrf: "wrong".into(),
        },
    ] {
        let (status, _) = send(
            &state,
            "POST",
            "/automation",
            Some(json!({"action":"terminal-open","mode":"root"})),
            auth,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    system.set("smart-pool-status", json!({"pools":[]}));
    let (status, _) = send(&state, "GET", "/storage/smart-pools", None, &ben).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, reply) = send(&state, "GET", "/storage/smart-pools", None, &anna).await;
    assert_eq!((status, reply), (StatusCode::OK, json!({"pools":[]})));
    for path in ["/apps/usage", "/apps/custom-id/logs"] {
        assert_eq!(
            send(&state, "GET", path, None, &ben).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let console = json!({"action":"terminal-open","mode":"root","container":"a".repeat(64)});
    assert_eq!(
        send(&state, "POST", "/automation", Some(console), &ben)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for operation in [
        "dataset-change",
        "smb-options",
        "share-group-set",
        "share-group-remove",
        "smart-folder-create",
        "smart-folder-delete",
        "smart-folder-restore-deleted",
        "smart-folder-purge-deleted",
        "smart-pool-create",
        "smart-pool-destroy",
        "smart-pool-scrub",
        "smart-pool-job-control",
        "smart-pool-adjudicate",
    ] {
        let request = json!({"operation":operation,"params":{"pool":"test"}});
        assert_eq!(
            send(&state, "POST", "/operations", Some(request.clone()), &ben)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&state, "POST", "/operations", Some(request), &anna)
                .await
                .0,
            StatusCode::OK
        );
    }
    let (status, _) = send(&state, "GET", "/storage", None, &ben).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn destructive_actions_require_confirmation() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    let mut planned = record("planned");
    planned["operation"] = "pool-destroy".into();
    system.set("status", planned.clone());
    planned["state"] = "queued".into();
    system.set("submit", planned);
    let path = "/operations/0123456789abcdef0123456789abcdef/submit";
    let submitted = || {
        let calls = system.calls();
        calls.iter().any(|c| matches!(c, Call::Submit { .. }))
    };
    for password in [json!(null), json!("not the password")] {
        let body = json!({"planSha256": "ab", "password": password});
        let (status, reply) = send(&state, "POST", path, Some(body), &anna).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(reply["code"], "wrong-password");
        assert!(!submitted());
    }
    let body = json!({"planSha256": "ab", "password": PASSWORD});
    let (status, reply) = send(&state, "POST", path, Some(body), &anna).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(submitted());
    reset_requires_both_confirmations_and_defaults_to_preview().await;
}

#[tokio::test]
async fn accounts_and_their_share_passwords() {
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
        password: String::new()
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
    let (status, refused) = send(
        &state,
        "POST",
        "/accounts",
        Some(json!({"name": "root", "password": PASSWORD, "role": "member"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "name-reserved");

    let (_, list) = send(&state, "GET", "/accounts", None, &anna).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[1]["sharePassword"], false);

    let before = system.calls().len();
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/ben/password",
        Some(json!({"password": "another long passphrase"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(system.calls().len(), before);

    let (status, reply) = send(
        &state,
        "POST",
        "/accounts/ben/share-password",
        Some(json!({})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let generated = reply["generated"].as_str().unwrap().to_owned();
    assert_eq!(generated.len(), 29);
    assert!(system.calls().contains(&Call::SetShareUser {
        name: "ben".into(),
        password: generated.clone()
    }));
    let (_, list) = send(&state, "GET", "/accounts", None, &anna).await;
    assert_eq!(list[1]["sharePassword"], true);

    let (_, reply) = send(
        &state,
        "POST",
        "/auth/login",
        Some(json!({"name": "ben", "password": "another long passphrase"})),
        &Auth::default(),
    )
    .await;
    let ben = auth_of(&reply);
    let (status, reply) = send(
        &state,
        "POST",
        "/accounts/ben/share-password",
        Some(json!({"password": "bens own share pass"})),
        &ben,
    )
    .await;
    assert_eq!((status, reply.get("generated")), (StatusCode::OK, None));
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/anna/share-password",
        Some(json!({})),
        &ben,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/ben/share-password",
        Some(json!({"password": "short"})),
        &ben,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    for kind in ["space", "failure-preview"] {
        let path = format!("/storage/smart-pools/{kind}");
        let params = json!({"pool":"example","lost":["disk"]});
        system.set(&format!("smart-pool-{kind}"), json!({"forecast":true}));
        assert_eq!(
            send(&state, "POST", &path, Some(params.clone()), &ben)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, result) = send(&state, "POST", &path, Some(params.clone()), &anna).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["forecast"], true);
        assert!(matches!(system.calls().last(),Some(Call::Query{params:p,..}) if p==&params));
    }

    system.set("plan", record("planned"));
    let request = json!({"operation":"smart-folder-share","params":{"users":["ben"],"principals":{"fake":"ben"}}});
    let (status, _) = send(&state, "POST", "/operations", Some(request), &anna).await;
    assert_eq!(status, StatusCode::OK);
    let Some(Call::Plan { params, .. }) = system.calls().last().cloned() else {
        panic!("missing reviewed share plan")
    };
    let principals = params["principals"].as_object().unwrap();
    assert_eq!(principals.len(), 1);
    assert!(!principals.contains_key("fake"));
    assert!(
        principals
            .iter()
            .any(|(uid, name)| uid.len() == 32 && name == "ben")
    );

    let (status, _) = send(&state, "DELETE", "/accounts/ben/share-password", None, &ben).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        system.calls().last(),
        Some(&Call::SetShareUser {
            name: "ben".into(),
            password: String::new()
        })
    );

    system.set("share-user", json!("refused:user-failed: smbpasswd failed"));
    let (status, _) = send(
        &state,
        "POST",
        "/accounts/ben/share-password",
        Some(json!({})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, list) = send(&state, "GET", "/accounts", None, &anna).await;
    assert_eq!(list[1]["sharePassword"], false);
    system.set("share-user", Value::Null);

    let (status, body) = send(&state, "DELETE", "/accounts/anna", None, &anna).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("self"))
    );
    system.set(
        "smart-revoke",
        json!("refused:storage-state-unavailable: journal missing"),
    );
    let (status, _) = send(&state, "DELETE", "/accounts/ben", None, &anna).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, accounts) = send(&state, "GET", "/accounts", None, &anna).await;
    assert_eq!(accounts[1]["name"], "ben");
    assert!(
        matches!(system.calls().last(),Some(Call::RevokeSmartAccount{uid}) if accounts[1]["uid128"]==*uid)
    );
    system.set("smart-revoke", Value::Null);
    system.set("share-user", json!("refused:user-failed: userdel failed"));
    let (status, _) = send(&state, "DELETE", "/accounts/ben", None, &anna).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    system.set("share-user", Value::Null);
    let removals = || {
        let ben = Call::RemoveShareUser { name: "ben".into() };
        system.calls().iter().filter(|c| **c == ben).count()
    };
    let before = removals();
    for _ in 0..2 {
        enzimos_server_api::accounts::finish_login_removals(&state).await;
    }
    assert_eq!(removals(), before + 1);
    let (status, _) = send(&state, "DELETE", "/accounts/ben", None, &anna).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn files_go_to_the_root_service_as_the_signed_in_account() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set(
        "files-shares",
        json!([{"name": "photos", "level": "write", "readOnly": false, "snapshots": true}]),
    );
    let (status, body) = send(&state, "GET", "/files", None, &anna).await;
    assert_eq!(
        (status, body[0]["name"].as_str()),
        (StatusCode::OK, Some("photos"))
    );
    let (status, _) = send(&state, "GET", "/files", None, &Auth::default()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (_, accounts) = send(&state, "GET", "/accounts", None, &anna).await;
    let uid = &accounts[0]["uid128"];
    assert!(uid.is_string());
    system.set("files-restore-status", json!({"job":"pending","bytes":42}));
    let (status, _) = send(
        &state,
        "POST",
        "/files/photos/restore-status",
        Some(json!({"uid":"other","job":"pending","share":"other"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.calls().contains(&Call::Files {
        account: "anna".into(),
        action: "restore-status".into(),
        params: json!({"share":"photos","uid":uid,"job":"pending"}),
    }));
    system.set("files-restore-cancel", json!({"job":"pending","bytes":42}));
    let (status, _) = send(
        &state,
        "POST",
        "/files/photos/restore-cancel",
        Some(json!({"uid":"other","job":"pending","share":"other"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.calls().contains(&Call::Files {
        account: "anna".into(),
        action: "restore-cancel".into(),
        params: json!({"share":"photos","uid":uid,"job":"pending"}),
    }));
    system.set("files-list", json!({"entries":[],"next":null}));
    let (status, _) = send(
        &state,
        "GET",
        "/files/photos/list?cursor=fOld%20name&snapshot=first&sort=size&down=true&limit=50",
        None,
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.calls().contains(&Call::Files {
        account: "anna".into(),
        action: "list".into(),
        params: json!({"share":"photos","uid":uid,"path":"","snapshot":"first","cursor":"fOld name","sort":"size","down":true,"limit":50}),
    }));
    let (status, _) = send(
        &state,
        "GET",
        "/files/photos/snapshots",
        None,
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    system.set("files-delete", json!({"deleted": 1}));
    let (status, _) = send(
        &state,
        "POST",
        "/files/photos/delete",
        Some(json!({"paths": ["a.jpg"], "share": "other"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.calls().contains(&Call::Files {
        account: "anna".into(),
        action: "delete".into(),
        params: json!({"paths": ["a.jpg"], "share": "photos","uid":uid}),
    }));
    let (status, _) = send(
        &state,
        "POST",
        "/files/photos/chmod",
        Some(json!({})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn only_administrators_ask_for_what_others_deleted() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    let ben = json!({"name": "ben", "password": PASSWORD, "role": "member"});
    let (status, _) = send(&state, "POST", "/accounts", Some(ben), &anna).await;
    assert_eq!(status, StatusCode::CREATED);
    let login = json!({"name": "ben", "password": PASSWORD});
    let (_, reply) = send(&state, "POST", "/auth/login", Some(login), &Auth::default()).await;
    let ben = auth_of(&reply);
    let (_, accounts) = send(&state, "GET", "/accounts", None, &anna).await;
    let uid = &accounts[1]["uid128"];
    for (auth, everyone) in [(&anna, true), (&ben, false)] {
        system.set(
            "files-deleted",
            json!({"items":[{"id":"a","uid":uid},{"id":"b","uid":"gone"},{"id":"c"}]}),
        );
        let path = "/files/photos/deleted";
        let (status, body) = send(
            &state,
            "POST",
            path,
            Some(json!({"everyone":!everyone})),
            auth,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["items"],
            json!([{"id":"a","deletedBy":"ben"},{"id":"b","deletedBy":""},{"id":"c"}])
        );
        assert!(matches!(
            system.calls().last(),
            Some(Call::Files { params, .. }) if params["everyone"] == everyone
        ));
    }
}

async fn reset_requires_both_confirmations_and_defaults_to_preview() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set("factory-reset", json!({"applied":false}));
    let host = enzimos_server_api::hostname();
    let path = "/settings/factory-reset";
    for (name, password, status) in [
        ("wrong.invalid", PASSWORD, StatusCode::BAD_REQUEST),
        (host.as_str(), "wrong", StatusCode::FORBIDDEN),
        (host.as_str(), PASSWORD, StatusCode::OK),
    ] {
        let (code, _) = send(
            &state,
            "POST",
            path,
            Some(json!({"hostname":name,"password":password})),
            &anna,
        )
        .await;
        assert_eq!(code, status);
    }
    assert_eq!(
        system
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::FactoryReset { .. }))
            .count(),
        1
    );
    assert!(system.calls().contains(&Call::FactoryReset {
        hostname: host.trim().into(),
        apply: false
    }));
}

async fn download(state: &AppState, body: Value, auth: &Auth) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/settings/config-backup")
        .header(header::COOKIE, &auth.cookie)
        .header("x-csrf-token", &auth.csrf)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = router(state.clone()).oneshot(req).await.unwrap();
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
async fn a_configuration_backup_sets_up_a_new_server() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    let root_part = json!({"version": 2, "storage": {"pools": [{"name": "tank"}], "shares": [{"name": "media"}]}, "apps": [], "ups": {"mode": "usb"}, "users": [{"name": "anna", "uid": 20001}]});
    system.set("export-config", root_part.clone());
    let passphrase = "a long backup passphrase";
    let (status, _) = download(
        &state,
        json!({"passphrase": "short", "currentPassword": PASSWORD}),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = download(
        &state,
        json!({"passphrase": passphrase, "currentPassword": "not the password"}),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &state,
        "PUT",
        "/settings/locale",
        Some(json!({"locale":"hi"})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, file) = download(
        &state,
        json!({"passphrase": passphrase, "currentPassword": PASSWORD}),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    system.set("time-zone", json!({"timeZone":"UTC","timeZones":["UTC"]}));
    let (_, settings) = send(&state, "GET", "/settings", None, &anna).await;
    assert_eq!(settings["lastConfigBackupAt"], state.now());
    assert!(file.starts_with(b"ENZSCFG1") && !String::from_utf8_lossy(&file).contains("anna"));
    let data = data_encoding::BASE64.encode(&file);

    let (fresh, fresh_system) = fixture();
    let restore = |apply: bool, passphrase: &str| json!({"setupToken": "test-setup-code", "passphrase": passphrase, "data": data, "apply": apply});
    let (status, reply) = send(
        &fresh,
        "POST",
        "/setup/restore",
        Some(restore(false, "wrong passphrase!!")),
        &Auth::default(),
    )
    .await;
    assert_eq!(
        (status, reply["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("backup-unreadable"))
    );
    fresh_system.set(
        "restore-check",
        json!({"poolStates": {"tank": "found"}, "appsWaiting": []}),
    );
    let (status, reply) = send(
        &fresh,
        "POST",
        "/setup/restore",
        Some(restore(false, passphrase)),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply["accounts"],
        json!([{"name": "anna", "role": "admin"}])
    );
    assert_eq!(
        (
            reply["pools"].clone(),
            reply["shares"].clone(),
            reply["ups"].clone()
        ),
        (json!(["tank"]), json!(["media"]), json!("usb"))
    );
    assert_eq!(reply["poolStates"], json!({"tank": "found"}));
    // Reading only asks the root service to check its part, with the setup code; nothing changes.
    assert!(fresh_system.calls().iter().all(|c| matches!(c,
        Call::Query { name, params } if name == "restore-check" && params["code"] == "test-setup-code")));

    fresh_system.set(
        "restore-config",
        json!({"id": "r1", "pools": ["tank"], "missing": []}),
    );
    fresh_system.set("restore-finish", json!({"apps": {}}));
    let (status, reply) = send(
        &fresh,
        "POST",
        "/setup/restore",
        Some(restore(true, passphrase)),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["accounts"], json!(["anna"]));
    assert_eq!(reply["system"]["pools"], json!(["tank"]));
    let calls = fresh_system.calls();
    // The root part goes with the digest of the account part, so the
    // restore the root service records stands for both.
    let first = calls.iter().position(|c| {
        matches!(c, Call::RestoreConfig { bundle, code, .. }
        if bundle["apiSha256"].as_str().is_some_and(|d| d.len() == 64)
            && { let mut b = bundle.clone(); b.as_object_mut().unwrap().remove("apiSha256"); b == root_part }
            && code == "test-setup-code")
    });
    let finish = calls
        .iter()
        .position(|c| *c == Call::RestoreFinish { id: "r1".into() });
    assert!(
        first.is_some() && finish.is_some() && first < finish,
        "{calls:?}"
    );
    assert_eq!(calls.last(), Some(&Call::CloseSetup), "{calls:?}");
    let (status, restored) = send(
        &fresh,
        "POST",
        "/auth/login",
        Some(json!({"name": "anna", "password": PASSWORD})),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["session"]["locale"], "hi");
    let (status, _) = send(
        &fresh,
        "POST",
        "/setup/restore",
        Some(restore(true, passphrase)),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn setup_and_restore_exclude_each_other() {
    let (state, system) = fixture();
    system.set(
        "begin-setup",
        json!("refused:restore-interrupted: a settings restore didn't finish"),
    );
    let setup = json!({"setupToken": "test-setup-code", "name": "eve", "password": PASSWORD});
    let (status, reply) = send(
        &state,
        "POST",
        "/setup",
        Some(setup.clone()),
        &Auth::default(),
    )
    .await;
    assert_eq!(
        (status, reply["code"].as_str()),
        (StatusCode::CONFLICT, Some("restore-interrupted"))
    );
    assert!(!system.calls().contains(&Call::CloseSetup));
    let (status, _) = send(
        &state,
        "POST",
        "/setup/restore/abandon",
        Some(json!({"setupToken": "wrong-code"})),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    system.set("abandon-restore", Value::Null);
    let (status, _) = send(
        &state,
        "POST",
        "/setup/restore/abandon",
        Some(json!({"setupToken": "test-setup-code"})),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(system.calls().contains(&Call::AbandonRestore {
        code: "test-setup-code".into()
    }));
    system.set("begin-setup", Value::Null);
    let (status, _) = send(&state, "POST", "/setup", Some(setup), &Auth::default()).await;
    assert_eq!(status, StatusCode::OK);
    accounts_already_written_turn_restore_and_discard_away().await;
}

async fn a_setup_whose_request_goes_away_still_finishes() {
    let (state, system) = fixture();
    let request = Request::post("/api/v1/setup")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"setupToken": "test-setup-code", "name": "anna", "password": PASSWORD})
                .to_string(),
        ))
        .unwrap();
    let _ = tokio::time::timeout(
        std::time::Duration::ZERO,
        router(state.clone()).oneshot(request),
    )
    .await;
    for _ in 0..200 {
        if system.calls().contains(&Call::CloseSetup) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let count = state
        .store
        .run(|conn| enzimos_server_api::store::account_count(conn))
        .await
        .unwrap();
    assert_eq!(count, 1, "{:?}", system.calls());
    assert!(
        system.calls().contains(&Call::CloseSetup),
        "{:?}",
        system.calls()
    );
    // The slot is free again: a restore is now turned away as set up, not as running.
    let (status, reply) = send(
        &state,
        "POST",
        "/setup/restore/abandon",
        Some(json!({"setupToken": "test-setup-code"})),
        &Auth::default(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_ne!(reply["code"], "restore-running");
}

async fn accounts_already_written_turn_restore_and_discard_away() {
    let (state, system) = fixture();
    // An administrator written by a setup whose request went away before it could close setup.
    state
        .store
        .run(|conn| {
            enzimos_server_api::store::insert_account(
                conn,
                "anna",
                enzimos_server_protocol::Role::Admin,
                "x",
                1,
            )?;
            Ok(())
        })
        .await
        .unwrap();
    system.set("abandon-restore", Value::Null);
    let (status, reply) = send(
        &state,
        "POST",
        "/setup/restore/abandon",
        Some(json!({"setupToken": "test-setup-code"})),
        &Auth::default(),
    )
    .await;
    assert_eq!(
        (status, reply["code"].as_str()),
        (StatusCode::CONFLICT, Some("already-set-up"))
    );
    assert!(
        !system
            .calls()
            .iter()
            .any(|c| matches!(c, Call::AbandonRestore { .. }))
    );
    for _ in 0..200 {
        if system.calls().contains(&Call::CloseSetup) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("setup was not settled: {:?}", system.calls());
}

#[tokio::test]
async fn private_controls_require_admin_and_csrf() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    let path = "/apps/backup";
    let key = Some(json!({"action":"key"}));
    assert_eq!(
        send(&state, "POST", path, key.clone(), &Auth::default())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let no_token = Auth {
        cookie: anna.cookie.clone(),
        csrf: String::new(),
    };
    assert_eq!(
        send(&state, "POST", path, key.clone(), &no_token).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = send(
        &state,
        "POST",
        "/accounts",
        Some(json!({"name":"bob","role":"member","password":PASSWORD})),
        &anna,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, reply) = send(
        &state,
        "POST",
        "/auth/login",
        Some(json!({"name":"bob","password":PASSWORD})),
        &Auth::default(),
    )
    .await;
    let bob = auth_of(&reply);
    for auth in [&bob, &no_token] {
        let request =
            json!({"action":"update-credentials","access":"new-id","secret":"new-secret"});
        assert_eq!(
            send(
                &state,
                "POST",
                "/settings/cloud-backup",
                Some(request),
                auth
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    assert!(
        !system
            .calls()
            .iter()
            .any(|c| matches!(c, Call::CloudBackup(_)))
    );
    let ssh = "/settings/ssh";
    for action in ["list", "configure", "add", "remove"] {
        let body = Some(json!({"action":action}));
        assert_eq!(
            send(&state, "POST", ssh, body.clone(), &Auth::default())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        for auth in [&bob, &no_token] {
            assert_eq!(
                send(&state, "POST", ssh, body.clone(), auth).await.0,
                StatusCode::FORBIDDEN
            );
        }
    }
    assert_eq!(
        send(&state, "GET", "/sensors", None, &bob).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(!system.calls().iter().any(|c| matches!(c, Call::Ssh(_))));
    system.set("ssh", json!({"keys":[]}));
    let grant = Some(json!({"action":"add","user":"bob","uid":"forged","key":"public"}));
    assert_eq!(
        send(&state, "POST", ssh, grant, &anna).await.0,
        StatusCode::OK
    );
    assert!(
        system
            .calls()
            .iter()
            .any(|c| matches!(c,Call::Ssh(v) if v["uid"].as_str().is_some_and(|id| id.len()==32)))
    );
    let mounts = "/storage/mounts";
    let profile = Some(json!({"action":"mount","password":"private-test-string"}));
    assert_eq!(
        send(&state, "POST", mounts, profile.clone(), &Auth::default())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for auth in [&bob, &no_token] {
        for action in ["list", "mount", "eject"] {
            assert_eq!(
                send(&state, "POST", mounts, Some(json!({"action":action})), auth)
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
    }
    assert!(!system.calls().iter().any(|c| matches!(c, Call::Mounts(_))));
    system.set("mounts", json!({}));
    assert_eq!(
        send(&state, "POST", mounts, profile, &anna).await.0,
        StatusCode::OK
    );
    assert!(!format!("{:?}", system.calls()).contains("private-test-string"));
    for action in ["list", "key", "definition", "restore", "cancel", "schedule"] {
        assert_eq!(
            send(&state, "POST", path, Some(json!({"action":action})), &bob)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    assert!(
        !system
            .calls()
            .iter()
            .any(|c| matches!(c, Call::AppBackup(_)))
    );
    system.set("app-backup", json!({"key":"available"}));
    assert_eq!(
        send(&state, "POST", path, key, &anna).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn smart_encryption_binds_preparation_and_keeps_keys_out_of_operations() {
    let (state, system) = fixture();
    let anna = admin(&state).await;
    system.set("plan", record("planned"));
    let request = json!({"operation":"smart-pool-create","params":{"encrypted":true,"prepId":"confirmed","prepActor":"forged","prepSession":"forged"}});
    assert_eq!(
        send(&state, "POST", "/operations", Some(request), &anna)
            .await
            .0,
        StatusCode::OK
    );
    let params = system
        .calls()
        .into_iter()
        .find_map(|call| match call {
            Call::Plan { params, .. } => Some(params),
            _ => None,
        })
        .unwrap();
    assert_eq!(params["prepActor"], "anna");
    assert_ne!(params["prepSession"], "forged");
    let id = "0123456789abcdef0123456789abcdef";
    for (action, query, body) in [
        (
            "unlock",
            "smart-pool-unlock",
            json!({"secret":"fixture-only"}),
        ),
        (
            "rotate-key",
            "smart-pool-rotate-key",
            json!({"recoveryKey":"fixture-only","prepId":"replacement"}),
        ),
    ] {
        let url = format!("/storage/smart-pools/{id}/{action}");
        system.set(query, json!({"generation":2}));
        assert_eq!(
            send(&state, "POST", &url, Some(body.clone()), &Auth::default())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, response) = send(&state, "POST", &url, Some(body), &anna).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert!(system.calls().iter().any(|c|matches!(c,Call::Query{name,params:p} if name==query && p["pool"]==id && (action=="unlock" || p["prepSession"]==params["prepSession"]))));
    }
    assert_eq!(
        system
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Plan { .. }))
            .count(),
        1
    );
}
