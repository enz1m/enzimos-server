//! AI agents: connecting one, what its tokens are worth and when they end.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use enzimos_server_api::system::{Call, FixedSystem};
use enzimos_server_api::{AppState, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";
const HOST: &str = "https://localhost";
const REDIRECT: &str = "http://127.0.0.1:43123/callback";
const VERIFIER: &str = "0123456789012345678901234567890123456789abc";

struct Reply {
    status: StatusCode,
    cookie: String,
    body: Value,
}

async fn call(state: &AppState, from: &str, request: Request<Body>) -> Reply {
    let mut request = request;
    let from: SocketAddr = from.parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(from));
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned());
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        cookie: cookie.unwrap_or_default(),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

const NEAR: &str = "192.168.1.20:50000";

struct Person {
    cookie: String,
    csrf: String,
}

async fn api(state: &AppState, who: &Person, method: &str, path: &str, body: Value) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(format!("{HOST}/api/v1{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &who.cookie)
        .header("x-csrf-token", &who.csrf);
    call(
        state,
        NEAR,
        request.body(Body::from(body.to_string())).unwrap(),
    )
    .await
}

async fn sign_in(state: &AppState, path: &str, body: Value) -> Person {
    let nobody = Person {
        cookie: String::new(),
        csrf: String::new(),
    };
    let reply = api(state, &nobody, "POST", path, body).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    Person {
        cookie: reply.cookie,
        csrf: reply.body["session"]["csrfToken"].as_str().unwrap().into(),
    }
}

async fn login(state: &AppState, name: &str, password: &str) -> Person {
    sign_in(
        state,
        "/auth/login",
        json!({"name": name, "password": password}),
    )
    .await
}

/// A server with agents on and its administrator anna.
async fn server() -> (AppState, Arc<AtomicI64>, Person) {
    let (state, clock) = AppState::for_tests(None);
    let state = state.with_system(Arc::new(FixedSystem::default()));
    let anna = sign_in(
        &state,
        "/setup",
        json!({"setupToken": "test-setup-code", "name": "anna", "password": PASSWORD}),
    )
    .await;
    let on = json!({"enabled": true, "password": PASSWORD});
    let reply = api(&state, &anna, "PUT", "/agents/enabled", on).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
    (state, clock, anna)
}

async fn form(state: &AppState, path: &str, fields: &[(&str, &str)]) -> Reply {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    let request = Request::post(format!("{HOST}{path}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    call(state, NEAR, request.body(Body::from(body)).unwrap()).await
}

async fn register(state: &AppState) -> String {
    let request = Request::post(format!("{HOST}/oauth/register"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"client_name": "Codex", "redirect_uris": ["http://127.0.0.1/callback"]})
                .to_string(),
        ))
        .unwrap();
    let reply = call(state, NEAR, request).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    reply.body["client_id"].as_str().unwrap().to_owned()
}

fn query(client: &str, redirect: &str) -> String {
    let challenge = BASE64URL_NOPAD.encode(&Sha256::digest(VERIFIER));
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", client),
            ("redirect_uri", redirect),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("resource", "https://localhost/mcp"),
            ("state", "abc"),
        ])
        .finish()
}

fn allow(client: &str, password: &str) -> Value {
    json!({"query": query(client, REDIRECT), "access": {"level": "look", "sandboxes": false},
           "days": 90, "password": password})
}

async fn code(state: &AppState, who: &Person, client: &str, password: &str) -> String {
    let reply = api(
        state,
        who,
        "POST",
        "/agents/connect",
        allow(client, password),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let url = url::Url::parse(reply.body["redirect"].as_str().unwrap()).unwrap();
    assert!(url.as_str().starts_with(REDIRECT));
    let (_, code) = url.query_pairs().find(|(k, _)| k == "code").unwrap();
    code.into_owned()
}

async fn redeem(state: &AppState, client: &str, code: &str, verifier: &str) -> Reply {
    let fields = [
        ("grant_type", "authorization_code"),
        ("client_id", client),
        ("code", code),
        ("redirect_uri", REDIRECT),
        ("code_verifier", verifier),
    ];
    form(state, "/oauth/token", &fields).await
}

async fn renew(state: &AppState, client: &str, refresh: &str) -> Reply {
    let fields = [
        ("grant_type", "refresh_token"),
        ("client_id", client),
        ("refresh_token", refresh),
    ];
    form(state, "/oauth/token", &fields).await
}

fn text(reply: &Reply, field: &str) -> String {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body[field].as_str().unwrap().to_owned()
}

/// Connects an agent and returns its access and refresh tokens.
async fn connect(state: &AppState, who: &Person, client: &str, password: &str) -> (String, String) {
    let code = code(state, who, client, password).await;
    let reply = redeem(state, client, &code, VERIFIER).await;
    (text(&reply, "access_token"), text(&reply, "refresh_token"))
}

fn rpc(token: &str) -> axum::http::request::Builder {
    Request::post(format!("{HOST}/mcp"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-11-25")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
}

async fn ask(state: &AppState, token: &str, method: &str, params: Value) -> Reply {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let request = rpc(token).body(Body::from(body.to_string()));
    call(state, NEAR, request.unwrap()).await
}

async fn works(state: &AppState, token: &str) -> bool {
    ask(state, token, "tools/list", json!({})).await.status == StatusCode::OK
}

#[tokio::test]
async fn an_agent_connects_only_with_the_password_and_its_own_code() {
    let (state, clock, anna) = server().await;
    let client = register(&state).await;

    let reply = api(
        &state,
        &anna,
        "POST",
        "/agents/connect",
        allow(&client, "wrong"),
    )
    .await;
    assert_eq!(reply.body["code"], "wrong-password");
    for elsewhere in ["https://evil.example/callback", "http://127.0.0.1/other"] {
        let ask = json!({"query": query(&client, elsewhere)});
        let reply = api(&state, &anna, "POST", "/agents/ask", ask).await;
        assert_eq!(reply.body["code"], "agent-request-invalid", "{elsewhere}");
    }

    let other = query(&client, REDIRECT).replace("localhost%2Fmcp", "localhost%3A9999%2Fmcp");
    let reply = api(
        &state,
        &anna,
        "POST",
        "/agents/ask",
        json!({"query": other}),
    )
    .await;
    assert_eq!(reply.body["code"], "agent-request-invalid");
    let mut more = allow(&client, PASSWORD);
    more["access"]["level"] = "manage".into();
    let reply = api(&state, &anna, "POST", "/agents/connect", more).await;
    assert_eq!(reply.body["code"], "request-invalid");

    let spent = code(&state, &anna, &client, PASSWORD).await;
    let wrong = redeem(&state, &client, &spent, &VERIFIER.replace('0', "1")).await;
    assert_eq!(wrong.body["error"], "invalid_grant");
    let again = redeem(&state, &client, &spent, VERIFIER).await;
    assert_eq!(again.body["error"], "invalid_grant");

    let (token, _) = connect(&state, &anna, &client, PASSWORD).await;
    let tools = ask(&state, &token, "tools/list", json!({})).await;
    assert_eq!(tools.body["result"]["tools"][0]["name"], "server_status");
    let status = ask(
        &state,
        &token,
        "tools/call",
        json!({"name": "server_status", "arguments": {}}),
    )
    .await;
    assert!(
        status.body["result"]["structuredContent"]["name"].is_string(),
        "{}",
        status.body
    );
    let shown = api(&state, &anna, "GET", "/activity", Value::Null).await;
    let agents: Vec<_> = shown
        .body
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["agent"] == "Codex" && entry["actor"] == "anna")
        .map(|entry| entry["action"].as_str().unwrap())
        .collect();
    assert_eq!(agents[..3], ["agent-use", "agent-connect", "agent-allow"]);
    let request = Request::get(format!("{HOST}/api/v1/session"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let reply = call(&state, NEAR, request.body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let request = Request::post(format!("{HOST}/mcp")).header(header::COOKIE, &anna.cookie);
    let reply = call(&state, NEAR, request.body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    clock.fetch_add(601, Ordering::SeqCst);
    assert!(!works(&state, &token).await);
}

#[tokio::test]
async fn a_refresh_token_used_twice_ends_the_connection() {
    let (state, _, anna) = server().await;
    let client = register(&state).await;
    let (_, first) = connect(&state, &anna, &client, PASSWORD).await;

    let lost = text(&renew(&state, &client, &first).await, "access_token");
    let second = renew(&state, &client, &first).await;
    assert!(!works(&state, &lost).await);
    let token = text(&second, "access_token");
    assert!(works(&state, &token).await);

    let reply = renew(&state, &client, &first).await;
    assert_eq!(reply.body["error"], "invalid_grant");
    assert!(!works(&state, &token).await);
    let reply = renew(&state, &client, &text(&second, "refresh_token")).await;
    assert_eq!(reply.body["error"], "invalid_grant");
}

#[tokio::test]
async fn lost_rights_end_agents_for_good() {
    let (state, _, anna) = server().await;
    let account = json!({"name": "ben", "password": PASSWORD, "role": "admin"});
    let reply = api(&state, &anna, "POST", "/accounts", account).await;
    assert!(reply.status.is_success(), "{}", reply.body);
    let accounts = api(&state, &anna, "GET", "/accounts", Value::Null).await;
    let uid = accounts
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "ben")
        .unwrap()["uid128"]
        .clone();
    let ben = login(&state, "ben", PASSWORD).await;
    let client = register(&state).await;
    let (token, _) = connect(&state, &ben, &client, PASSWORD).await;
    assert!(works(&state, &token).await);
    for role in ["member", "admin"] {
        let change = json!({"uid128": uid, "role": role});
        let reply = api(&state, &anna, "POST", "/accounts/ben/role", change).await;
        assert!(reply.status.is_success(), "{}", reply.body);
    }
    assert!(!works(&state, &token).await);

    let (token, _) = connect(&state, &anna, &client, PASSWORD).await;
    let change = json!({"currentPassword": PASSWORD, "newPassword": "another good password"});
    let reply = api(&state, &anna, "POST", "/auth/password", change).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert!(!works(&state, &token).await);
}

#[tokio::test]
async fn agents_reach_the_server_only_locally_and_while_the_switch_is_on() {
    let (state, _, anna) = server().await;
    let client = register(&state).await;
    let (token, _) = connect(&state, &anna, &client, PASSWORD).await;
    let send = |from: &'static str, extra: Option<(&'static str, &'static str)>| {
        let (state, token) = (state.clone(), token.clone());
        async move {
            let mut request = rpc(&token);
            if let Some((name, value)) = extra {
                request = request.header(name, value);
            }
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
            let request = request.body(Body::from(body.to_string())).unwrap();
            call(&state, from, request).await.status
        }
    };
    assert_eq!(send(NEAR, None).await, StatusCode::OK);
    assert_eq!(send("203.0.113.9:1", None).await, StatusCode::FORBIDDEN);
    for header in [
        ("x-forwarded-for", "192.168.1.9"),
        ("origin", "https://localhost"),
    ] {
        assert_eq!(
            send(NEAR, Some(header)).await,
            StatusCode::FORBIDDEN,
            "{header:?}"
        );
    }
    let off = json!({"enabled": false});
    api(&state, &anna, "PUT", "/agents/enabled", off).await;
    assert_eq!(send(NEAR, None).await, StatusCode::NOT_FOUND);
    let on = json!({"enabled": true, "password": PASSWORD});
    api(&state, &anna, "PUT", "/agents/enabled", on).await;
    assert_eq!(send(NEAR, None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn looking_shows_no_secrets_or_serials_and_helps_with_wrong_names() {
    let (state, _, anna) = server().await;
    let app = |id: &str| {
        json!({"id": id, "name": id, "version": "1", "status": "running", "dataset": "tank/a",
            "gpu": false, "storage": [["photos", "Photos"]], "updateExpansions": [],
            "manualMigrations": false, "hasIcon": false,
            "advanced": {"memoryMb": 2048, "env": {"DB_PASSWORD": "hidden-value"},
                "command": ["serve", "hidden-value"]}})
    };
    let apps: Vec<_> = (0..200)
        .map(|n| app(&format!("filler-{n}")))
        .chain([app("immich")])
        .collect();
    let system = FixedSystem::default().with(
        "apps",
        json!({"catalogue": [], "installed": apps, "plainWebPorts": false}),
    );
    system.set(
        "storage",
        json!({"pools": [], "imports": [], "shares": [], "groups": [], "disks": [{
            "role": {"kind": "empty"}, "byId": "ata-hidden-value",
            "disk": {"name": "sda", "id": "wwn-hidden-value", "model": "Disk", "serial": "hidden-value",
                "sizeBytes": 1, "rotational": true, "transport": "sata", "health": "good",
                "healthNotes": []}}]}),
    );
    system.set(
        "smart-pool-status",
        json!({"pools": [{"pool": "p", "recordState": "active",
            "space": {"sizeBytes": 4000, "usedBytes": 300},
            "inventory": {
                "name": "family", "members": [],
                "areas": [{"id": "a", "preset": "safe", "readable": true}],
                "bindings": [{"fs_uuid": "a", "legs": ["1", "2"], "striped": false}],
                "paritySets": [{"fs_uuid": "b", "policy": {"recipe": {"p": 1}}}],
                "spaceByArea": {"a": {"freeBytes": 90}, "b": {"freeBytes": 70}},
                "folders": [
                    {"name": "Photos", "share": "photos", "area": "a", "publication": ["anna", "ben"],
                        "grants": [{"nameAtGrant": "anna", "edit": true}, {"nameAtGrant": "ben", "edit": false}]},
                    {"name": "Films", "area": "b"}]}}]}),
    );
    system.set(
        "smart-pool-space",
        json!({"presets": [{"capacity": {"preset": "safe", "allocatableBytes": 1000},
            "estimates": {"a": 80}}]}),
    );
    let state = state.with_system(system);
    let client = register(&state).await;
    let (token, _) = connect(&state, &anna, &client, PASSWORD).await;
    let use_tool = async |name: &str, arguments: Value| {
        let call = json!({"name": name, "arguments": arguments});
        let body = ask(&state, &token, "tools/call", call).await.body;
        assert!(!body.to_string().contains("hidden-value"), "{body}");
        body
    };
    let one = use_tool("get_apps", json!({"app": "immich"})).await;
    let one = &one["result"]["structuredContent"];
    assert_eq!(one["memoryLimitMb"], 2048);
    assert_eq!(one["variablesSet"], json!(["DB_PASSWORD"]));
    let all = use_tool("get_apps", json!({})).await;
    let all = &all["result"]["structuredContent"];
    assert!(all.to_string().len() <= 3000 && all["leftOut"]["apps"].as_u64() > Some(100));
    let wrong = use_tool("get_apps", json!({"app": "Imich"})).await;
    let help = wrong["result"]["content"][0]["text"].as_str().unwrap();
    assert!(help.contains("The closest: immich"), "{help}");
    let disks = use_tool("get_storage", json!({"only": "disks"})).await;
    let disks = &disks["result"]["structuredContent"];
    assert_eq!(disks["disks"][0]["disk"], "sda");
    assert!(disks["pools"].is_null());
    let storage = use_tool("get_storage", json!({})).await;
    let storage = &storage["result"]["structuredContent"];
    let room = json!({"safe": 1080, "parity": 70});
    assert_eq!(storage["pools"][0]["freeBytesByProtection"], room);
    assert_eq!(storage["folders"][0]["freeBytes"], 1080);
    let share = &storage["shares"][0];
    assert_eq!(
        (&share["share"], &share["mayRead"], &share["mayWrite"]),
        (&json!("photos"), &json!(["ben"]), &json!(["anna"]))
    );
    let typed = json!({"name": "hidden-value", "password": "x"});
    let nobody = Person {
        cookie: String::new(),
        csrf: String::new(),
    };
    api(&state, &nobody, "POST", "/auth/login", typed).await;
    let shown = api(&state, &anna, "GET", "/activity", Value::Null).await;
    assert!(!shown.body.to_string().contains("hidden-value"));
    let activity = use_tool("get_activity", json!({})).await;
    let newest = &activity["result"]["structuredContent"]["changes"][0];
    assert_eq!(newest["outcome"], "wrong-password");
    assert!(newest["account"].is_null());
    assert_eq!(
        activity["result"]["structuredContent"]["changes"][1]["agent"],
        "Codex"
    );
    for wrong in [
        json!({"only": "files"}),
        json!({"disk": "sda"}),
        json!({"only": 1}),
    ] {
        assert!(use_tool("get_storage", wrong).await["error"].is_object());
    }
}

#[tokio::test(start_paused = true)]
async fn agents_only_carry_out_known_plans_while_connected() {
    let (state, _, anna) = server().await;
    let system = FixedSystem::default().with(
        "apps",
        json!({"catalogue": [], "plainWebPorts": false, "installed": [{"id": "immich",
            "name": "Immich", "version": "1", "status": "running", "dataset": "tank/a",
            "gpu": false, "storage": [], "updateExpansions": [], "manualMigrations": false,
            "hasIcon": false}]}),
    );
    let state = state.with_system(system.clone());
    let answers = |step: &str, plan: Value| {
        for (call, state) in [("plan", "planned"), ("submit", "queued"), ("status", step)] {
            let record = json!({"id": "0", "operation": "app-control", "state": state,
                "plan": plan, "planSha256": "d", "progress": "", "result": null});
            system.set(call, record);
        }
        let cancelled = json!({"id": "0", "operation": "app-control", "state": "cancelled",
            "plan": plan, "planSha256": "d", "progress": "", "result": null});
        system.set("cancel", cancelled);
    };
    let plan = json!({"id": "immich", "name": "Immich", "action": "stop"});
    let client = register(&state).await;
    let (token, _) = connect(&state, &anna, &client, PASSWORD).await;
    let client = register(&state).await;
    let (other, _) = connect(&state, &anna, &client, PASSWORD).await;
    let use_tool = async |token: &str, name: &str, arguments: Value| {
        let call = json!({"name": name, "arguments": arguments});
        ask(&state, token, "tools/call", call).await.body
    };
    let stop = json!({"app": "immich", "action": "stop"});
    let submits = || {
        let calls = system.calls();
        calls
            .iter()
            .filter(|c| matches!(c, Call::Submit { .. }))
            .count()
    };

    answers("completed", plan.clone());
    let looking = use_tool(&token, "control_app", stop.clone()).await;
    assert!(looking["error"].is_object(), "{looking}");
    state
        .store
        .run(|conn| Ok(conn.execute("UPDATE agent_connections SET level = 'everyday'", [])?))
        .await
        .unwrap();
    let done = use_tool(&token, "control_app", stop.clone()).await;
    assert_eq!(
        done["result"]["structuredContent"]["state"], "done",
        "{done}"
    );
    let shown = api(&state, &anna, "GET", "/activity", Value::Null)
        .await
        .body;
    assert_eq!(shown[0]["detail"], "stop Immich", "{shown}");

    let pool = |used: u64| {
        json!({"disks": [], "imports": [], "shares": [], "pools": [{"name": "tank",
            "kind": "zfs", "layout": "single", "health": "online", "sizeBytes": 100,
            "usedBytes": used, "path": "/tank", "disks": [], "datasets": [{"name": "tank/photos",
                "path": "/tank/photos", "usedBytes": 1, "snapshotPolicy": {"hourly": 0,
                    "daily": 0, "weekly": 0, "monthly": 0}}]}]})
    };
    let snapshots = |count: usize| {
        let row = |n| {
            json!({"dataset": "tank/photos", "name": format!("agent-{n}"), "createdAt": 1,
                "automatic": false, "referencedBytes": null})
        };
        json!((0..count).map(row).collect::<Vec<_>>())
    };
    for (used, count, help) in [(91, 0, "almost full"), (50, 10, "10 snapshots")] {
        system.set("storage", pool(used));
        system.set("snapshots", snapshots(count));
        let full = use_tool(&token, "snapshot_folder", json!({"folder": "tank/photos"})).await;
        let text = full["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(help), "{text}");
    }

    let mut wider = plan.clone();
    wider["volumes"] = json!("removed");
    answers("completed", wider);
    let refused = use_tool(&token, "control_app", stop.clone()).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(matches!(system.calls().last(), Some(Call::Cancel { .. })));
    assert_eq!(submits(), 1);

    answers("queued", plan);
    let waiting = use_tool(&token, "control_app", stop.clone()).await;
    let waiting = &waiting["result"]["structuredContent"];
    assert_eq!(waiting["state"], "waiting", "{waiting}");
    let job = json!({"job": waiting["job"]});
    let again = use_tool(&token, "control_app", stop).await;
    assert_eq!(again["result"]["structuredContent"]["job"], waiting["job"]);
    let start = json!({"app": "immich", "action": "start"});
    let second = use_tool(&token, "control_app", start).await;
    assert_eq!(second["result"]["isError"], true);
    let foreign = use_tool(&other, "get_job", job).await;
    assert_eq!(foreign["result"]["isError"], true);
    assert_eq!(submits(), 2);

    let before = system.calls().len();
    let off = json!({"enabled": false});
    api(&state, &anna, "PUT", "/agents/enabled", off).await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let after = system.calls().split_off(before);
    assert!(after.iter().any(|c| matches!(c, Call::Cancel { .. })));
    let shown = api(&state, &anna, "GET", "/activity", Value::Null)
        .await
        .body;
    let outcomes: Vec<_> = shown
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["action"] == "app-control")
        .map(|entry| entry["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["cancelled", "submitted", "refused", "submitted"]);

    // One that was still waiting when the service stopped, and needs more
    // than its agent may do by now.
    let on = json!({"enabled": true, "password": PASSWORD});
    api(&state, &anna, "PUT", "/agents/enabled", on).await;
    let client = register(&state).await;
    connect(&state, &anna, &client, PASSWORD).await;
    let left = async || {
        let count = "SELECT count(*) FROM agent_changes";
        state
            .store
            .run(move |conn| Ok(conn.query_row(count, [], |r| r.get::<_, i64>(0))?))
            .await
            .unwrap()
    };
    assert_eq!(left().await, 0);
    let row = "UPDATE agent_connections SET level = 'everyday';
        INSERT INTO agent_changes
        SELECT '00000000000000000000000000000000', id, 'anna', 'Codex', 'app-control',
            'stop Immich', 'a', 'manage' FROM agent_connections LIMIT 1;";
    state
        .store
        .run(move |conn| Ok(conn.execute_batch(row)?))
        .await
        .unwrap();
    system.set("status", json!("refused:unavailable: made up"));
    enzimos_server_api::resume_agent_changes(state.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(310)).await;
    assert_eq!(left().await, 1);
    answers("queued", json!({}));
    let before = system.calls().len();
    enzimos_server_api::resume_agent_changes(state.clone()).await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let after = system.calls().split_off(before);
    assert!(after.iter().any(|c| matches!(c, Call::Cancel { .. })));
    assert_eq!(left().await, 0);
}
