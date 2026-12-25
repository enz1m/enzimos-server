//! End-to-end sign-in flows against the real router with an in-memory store.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use enzimos_server_api::auth::{COOKIE, IDLE_SECONDS, totp};
use enzimos_server_api::serve::PeerCertificate;
use enzimos_server_api::system::{Call, OpenedFuture, QueryFuture, SystemClient};
use enzimos_server_api::{AppState, router, store};
use http_body_util::BodyExt;
use proptest::prelude::*;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

struct Server {
    state: AppState,
    time: Arc<AtomicI64>,
}

#[derive(Default, Clone)]
struct Auth {
    cookie: Option<String>,
    csrf: Option<String>,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    json: Value,
}

impl Server {
    fn new() -> Self {
        let (state, time) = AppState::for_tests(None);
        Self {
            state: state.with_identity("tower", "tower.local", 443),
            time,
        }
    }

    fn advance(&self, seconds: i64) {
        self.time.fetch_add(seconds, Ordering::SeqCst);
    }

    fn now(&self) -> i64 {
        self.time.load(Ordering::SeqCst)
    }

    async fn open(&self, method: &str, path: &str, body: Body, auth: &Auth) -> Response {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::HOST, "tower.local")
            .header(
                header::COOKIE,
                format!("{COOKIE}={}", auth.cookie.as_deref().unwrap()),
            )
            .header("x-csrf-token", auth.csrf.as_deref().unwrap())
            .body(body)
            .unwrap();
        router(self.state.clone()).oneshot(req).await.unwrap()
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        auth: &Auth,
        extra: &[(&str, &str)],
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::HOST, "tower.local");
        if let Some(cookie) = &auth.cookie {
            req = req.header(header::COOKIE, format!("{COOKIE}={cookie}"));
        }
        if let Some(csrf) = &auth.csrf {
            req = req.header("x-csrf-token", csrf);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let response = router(self.state.clone()).oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            headers,
            json,
        }
    }

    async fn post(&self, path: &str, body: Value, auth: &Auth) -> Reply {
        self.send("POST", path, Some(body), auth, &[]).await
    }

    async fn get(&self, path: &str, auth: &Auth) -> Reply {
        self.send("GET", path, None, auth, &[]).await
    }

    /// Creates the first administrator and returns its session.
    async fn set_up(&self) -> Auth {
        let reply = self
            .post(
                "/setup",
                json!({"setupToken": "test-setup-code", "name": "anna", "password": PASSWORD}),
                &Auth::default(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        signed_in(&reply)
    }

    async fn login(&self, name: &str, password: &str) -> Reply {
        self.post(
            "/auth/login",
            json!({"name": name, "password": password}),
            &Auth::default(),
        )
        .await
    }
}

fn signed_in(reply: &Reply) -> Auth {
    assert_eq!(reply.json["status"], "signedIn", "{}", reply.json);
    let set_cookie = reply
        .headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        set_cookie.contains("HttpOnly")
            && set_cookie.contains("Secure")
            && set_cookie.contains("SameSite=Strict")
    );
    let cookie = set_cookie
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned();
    Auth {
        cookie: Some(cookie),
        csrf: Some(
            reply.json["session"]["csrfToken"]
                .as_str()
                .unwrap()
                .to_owned(),
        ),
    }
}

#[tokio::test]
async fn setup_needs_the_console_code_and_happens_once() {
    let server = Server::new();
    let health = async || {
        let health = server.get("/health", &Auth::default()).await.json;
        (health["setupRequired"] == true, health["starting"] == true)
    };
    let code = server.state.setup_token.lock().unwrap().take();
    assert_eq!(health().await, (false, true));
    *server.state.setup_token.lock().unwrap() = code;
    assert_eq!(health().await, (true, false));
    let wrong = server
        .post(
            "/setup",
            json!({"setupToken": "0000-0000-0000", "name": "anna", "password": PASSWORD}),
            &Auth::default(),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let short = server
        .post(
            "/setup",
            json!({"setupToken": "test-setup-code", "name": "anna", "password": "short"}),
            &Auth::default(),
        )
        .await;
    assert_eq!(short.json["code"], "password-too-short");
    let bad_name = server
        .post(
            "/setup",
            json!({"setupToken": "test-setup-code", "name": "Root!", "password": PASSWORD}),
            &Auth::default(),
        )
        .await;
    assert_eq!(bad_name.json["code"], "invalid-name");

    let auth = server.set_up().await;
    let session = server.get("/session", &auth).await;
    let uid = session.json["account"]["uid128"].as_str().unwrap();
    assert_eq!(uid.len(), 32);
    assert_eq!(
        session.json["account"],
        json!({"uid128":uid,"name": "anna", "role": "admin", "totpEnabled": false, "sharePassword": false})
    );
    assert_eq!(health().await, (false, false));
    let again = server
        .post(
            "/setup",
            json!({"setupToken": "test-setup-code", "name": "eve", "password": PASSWORD}),
            &Auth::default(),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn wrong_passwords_back_off_without_locking_out() {
    let server = Server::new();
    server.set_up().await;
    for _ in 0..5 {
        assert_eq!(
            server.login("anna", "nope nope nope").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let blocked = server.login("anna", PASSWORD).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.headers.get(header::RETRY_AFTER).unwrap(), "1");
    server.advance(1);
    signed_in(&server.login("anna", PASSWORD).await);
    // An unknown account fails the same way as a wrong password.
    let unknown = server.login("nobody", PASSWORD).await;
    assert_eq!(
        (unknown.status, unknown.json["code"].clone()),
        (StatusCode::UNAUTHORIZED, json!("wrong-credentials"))
    );
}

#[tokio::test]
async fn changes_need_csrf_and_same_origin() {
    let server = Server::new();
    let auth = server.set_up().await;
    let no_csrf = Auth {
        csrf: None,
        ..auth.clone()
    };
    assert_eq!(
        server
            .post("/auth/logout", json!({}), &no_csrf)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let wrong_csrf = Auth {
        csrf: Some("x".into()),
        ..auth.clone()
    };
    assert_eq!(
        server
            .post("/auth/logout", json!({}), &wrong_csrf)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let cross_site = server
        .send(
            "POST",
            "/auth/logout",
            Some(json!({})),
            &auth,
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    let other_origin = server
        .send(
            "POST",
            "/auth/logout",
            Some(json!({})),
            &auth,
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(other_origin.status, StatusCode::FORBIDDEN);
    let same_origin = server
        .send(
            "POST",
            "/auth/logout",
            Some(json!({})),
            &auth,
            &[
                ("origin", "https://tower.local"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
    assert_eq!(same_origin.status, StatusCode::NO_CONTENT);
    assert_eq!(
        server.get("/session", &auth).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn idle_sessions_expire() {
    let server = Server::new();
    let auth = server.set_up().await;
    server.advance(IDLE_SECONDS - 10);
    assert_eq!(server.get("/session", &auth).await.status, StatusCode::OK);
    server.advance(IDLE_SECONDS - 10);
    assert_eq!(
        server.get("/session", &auth).await.status,
        StatusCode::OK,
        "use keeps a session alive"
    );
    server.advance(IDLE_SECONDS + 1);
    assert_eq!(
        server.get("/session", &auth).await.status,
        StatusCode::UNAUTHORIZED
    );
}

fn code(secret_b32: &str, now: i64) -> String {
    let secret = data_encoding::BASE32_NOPAD
        .decode(secret_b32.as_bytes())
        .unwrap();
    format!("{:06}", totp::code_at(&secret, now / totp::STEP_SECONDS))
}

#[tokio::test]
async fn two_factor_sign_in_with_replay_protection_and_recovery_codes() {
    let server = Server::new();
    let auth = server.set_up().await;
    let setup = server.post("/auth/totp/setup", json!({}), &auth).await;
    let secret = setup.json["secret"].as_str().unwrap().to_owned();
    assert!(
        setup.json["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );
    assert_eq!(
        server
            .post("/auth/totp/enable", json!({"code": "000000"}), &auth)
            .await
            .json["code"],
        "wrong-code"
    );
    let enabled = server
        .post(
            "/auth/totp/enable",
            json!({"code": code(&secret, server.now())}),
            &auth,
        )
        .await;
    let recovery: Vec<String> = serde_json::from_value(enabled.json["codes"].clone()).unwrap();
    assert_eq!(recovery.len(), 10);

    // The code used to enable cannot be replayed to sign in.
    let first = server.login("anna", PASSWORD).await;
    let pending = first.json["pendingToken"].as_str().unwrap().to_owned();
    let replay = server
        .post(
            "/auth/login/totp",
            json!({"pendingToken": pending, "code": code(&secret, server.now())}),
            &Auth::default(),
        )
        .await;
    assert_eq!(replay.json["code"], "wrong-code");

    server.advance(totp::STEP_SECONDS);
    let fresh = code(&secret, server.now());
    signed_in(
        &server
            .post(
                "/auth/login/totp",
                json!({"pendingToken": pending, "code": fresh}),
                &Auth::default(),
            )
            .await,
    );

    let second = server.login("anna", PASSWORD).await;
    let pending = second.json["pendingToken"].as_str().unwrap().to_owned();
    let replay = server
        .post(
            "/auth/login/totp",
            json!({"pendingToken": pending, "code": fresh}),
            &Auth::default(),
        )
        .await;
    assert_eq!(replay.json["code"], "wrong-code", "a code works once");
    let upper = recovery[0].to_uppercase();
    signed_in(
        &server
            .post(
                "/auth/login/totp",
                json!({"pendingToken": pending, "code": upper}),
                &Auth::default(),
            )
            .await,
    );

    let third = server.login("anna", PASSWORD).await;
    let pending = third.json["pendingToken"].as_str().unwrap().to_owned();
    let reused = server
        .post(
            "/auth/login/totp",
            json!({"pendingToken": pending, "code": recovery[0]}),
            &Auth::default(),
        )
        .await;
    assert_eq!(
        reused.json["code"], "wrong-code",
        "a recovery code works once"
    );

    // The pending sign-in expires.
    server.advance(5 * 60);
    let expired = server
        .post(
            "/auth/login/totp",
            json!({"pendingToken": pending, "code": recovery[1]}),
            &Auth::default(),
        )
        .await;
    assert_eq!(expired.json["code"], "sign-in-expired");

    // A password change ends a sign-in that waits for its code.
    let started = server.login("anna", PASSWORD).await;
    let pending = started.json["pendingToken"].as_str().unwrap().to_owned();
    let change = json!({"currentPassword": PASSWORD, "newPassword": "a new long password"});
    let changed = server.post("/auth/password", change, &auth).await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT);
    let late = json!({"pendingToken": pending, "code": recovery[1]});
    let late = server
        .post("/auth/login/totp", late, &Auth::default())
        .await;
    assert_eq!(late.status, StatusCode::UNAUTHORIZED);

    // Guessing the code to turn the second factor off is slowed down.
    let mut last = StatusCode::OK;
    for _ in 0..6 {
        let guess = json!({"code": "000000"});
        last = server.post("/auth/totp/disable", guess, &auth).await.status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    // Without the phone, a recovery code turns it off.
    server.advance(3600);
    let code = json!({"code": recovery[1]});
    let off = server.post("/auth/totp/disable", code, &auth).await;
    assert_eq!(off.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn password_change_ends_other_sessions() {
    let server = Server::new();
    let first = server.set_up().await;
    let second = signed_in(&server.login("anna", PASSWORD).await);
    let wrong = server
        .post(
            "/auth/password",
            json!({"currentPassword": "not it at all", "newPassword": "a new long password"}),
            &first,
        )
        .await;
    assert_eq!(wrong.json["code"], "wrong-password");
    let ok = server
        .post(
            "/auth/password",
            json!({"currentPassword": PASSWORD, "newPassword": "a new long password"}),
            &first,
        )
        .await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert_eq!(server.get("/session", &first).await.status, StatusCode::OK);
    assert_eq!(
        server.get("/session", &second).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        server.login("anna", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    signed_in(&server.login("anna", "a new long password").await);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// Arbitrary request bodies are refused cleanly, never with a server error.
    #[test]
    fn arbitrary_bodies_never_cause_server_errors(body in proptest::collection::vec(any::<u8>(), 0..512), path in prop::sample::select(vec!["/auth/login", "/setup", "/auth/login/totp"])) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let server = Server::new();
            let req = Request::post(format!("/api/v1{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            let status = router(server.state.clone()).oneshot(req).await.unwrap().status();
            prop_assert!(!status.is_server_error(), "{status}");
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn the_setup_code_reaches_only_the_console_and_goes_away_after_setup() {
    use enzimos_server_api::auth::password::Hasher;
    use enzimos_server_api::{Config, SETUP_TOKEN_FILE};
    use std::os::unix::fs::PermissionsExt;

    // The service runs with a strict umask; the shared code must still be 0640.
    // umask is process-wide; it is restored below.
    let previous = nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
    let dir = tempfile::tempdir().unwrap();
    let console = dir.path().join("console");
    std::fs::create_dir(&console).unwrap();
    let config = Config {
        ui_dir: None,
        state_dir: dir.path().join("state"),
        console_dir: Some(console.clone()),
        backup_dir: None,
        ai_socket: None,
        ai_config: None,
        ai_models_dir: None,
    };
    // The API makes no code of its own: until the root service writes the
    // console's copy, setup can't start.
    let state = AppState::open_with(&config, Hasher::for_tests())
        .await
        .unwrap()
        .with_system(Arc::new(enzimos_server_api::system::FixedSystem::default()));
    let shared = console.join(SETUP_TOKEN_FILE);
    assert!(!shared.exists());
    assert!(!dir.path().join("state").join(SETUP_TOKEN_FILE).exists());
    let early = router(state.clone())
        .oneshot(
            Request::post("/api/v1/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"setupToken": "1234-5678-9012", "name": "anna", "password": PASSWORD})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(early.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The root service's copy for the console.
    std::fs::write(&shared, "1234-5678-9012\n").unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(
        std::fs::metadata(dir.path().join("state"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let code = std::fs::read_to_string(&shared).unwrap().trim().to_owned();
    assert_eq!(code.len(), 14, "four-digit groups: {code}");

    let reply = router(state)
        .oneshot(
            Request::post("/api/v1/setup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"setupToken": code, "name": "anna", "password": PASSWORD}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert!(!shared.exists());

    nix::sys::stat::umask(previous);
    // A restart with an administrator writes no new code.
    AppState::open_with(&config, Hasher::for_tests())
        .await
        .unwrap();
    assert!(!shared.exists());
}

#[tokio::test]
async fn access_key_scope_use_expiry_revoke_and_limits() {
    let s = Server::new();
    let a = s.set_up().await;
    let create = |scope: &str| json!({"label":"monitor","scope":scope,"days":1});
    let issued = s.post("/keys", create("read"), &a).await;
    assert_eq!(issued.status, 200);
    let secret = issued.json["token"].as_str().unwrap();
    let bearer = format!("Bearer {secret}");
    let h = [("authorization", bearer.as_str())];
    let none = Auth::default();
    assert_eq!(
        s.send("GET", "/notifications", None, &none, &h)
            .await
            .status,
        200
    );
    assert_eq!(
        s.send(
            "POST",
            "/notifications/read",
            Some(json!({"upTo":1})),
            &a,
            &h
        )
        .await
        .status,
        403
    );
    assert_eq!(s.send("GET", "/session", None, &a, &h).await.status, 403);
    let list = s.get("/keys", &a).await.json;
    assert_eq!(list[0]["lastUsed"], s.now());
    assert!(!list.to_string().contains(secret));
    let admin = s.post("/keys", create("admin"), &a).await;
    let token = format!("Bearer {}", admin.json["token"].as_str().unwrap());
    let ah = [("authorization", token.as_str())];
    assert_eq!(
        s.send(
            "POST",
            "/notifications/read",
            Some(json!({"upTo":1})),
            &none,
            &ah
        )
        .await
        .status,
        204
    );
    assert_eq!(
        s.send("POST", "/keys", Some(create("admin")), &none, &ah)
            .await
            .status,
        403
    );
    let path = format!("/keys/{}", issued.json["id"].as_str().unwrap());
    assert_eq!(s.send("DELETE", &path, None, &a, &[]).await.status, 204);
    assert_eq!(
        s.send("GET", "/notifications", None, &a, &h).await.status,
        401
    );
    for _ in 0..118 {
        assert_eq!(
            s.send("GET", "/notifications", None, &none, &ah)
                .await
                .status,
            200
        );
    }
    assert_eq!(
        s.send("GET", "/notifications", None, &none, &ah)
            .await
            .status,
        429
    );
    s.advance(61);
    assert_eq!(
        s.send("GET", "/notifications", None, &none, &ah)
            .await
            .status,
        200
    );
    s.advance(86400);
    assert_eq!(
        s.send("GET", "/notifications", None, &none, &ah)
            .await
            .status,
        401
    );
    let audit = s
        .state
        .store
        .run(|db| store::audit_actions(db))
        .await
        .unwrap();
    assert!(audit.iter().any(|(a, _)| a.starts_with("api-key-revoke")));
    assert!(!format!("{audit:?}").contains(secret));
    println!("ACCESS_KEY_OK");
}

#[tokio::test]
async fn access_key_cannot_outgrow_or_cross_accounts() {
    let s = Server::new();
    let admin = s.set_up().await;
    let hash = s.state.hasher.hash(PASSWORD.into()).await.unwrap();
    s.state
        .store
        .run(move |db| {
            store::insert_account(db, "ben", enzimos_server_protocol::Role::Member, &hash, 0)
        })
        .await
        .unwrap();
    let member = signed_in(&s.login("ben", PASSWORD).await);
    let body = |scope: &str| json!({"label":"test","scope":scope,"days":30});
    assert_eq!(s.post("/keys", body("admin"), &member).await.status, 403);
    let key = s.post("/keys", body("read"), &member).await.json;
    assert_eq!(s.get("/keys", &admin).await.json, json!([]));
    let path = format!("/keys/{}", key["id"].as_str().unwrap());
    assert_eq!(s.send("DELETE", &path, None, &admin, &[]).await.status, 404);
    let token = format!("Bearer {}", key["token"].as_str().unwrap());
    assert_eq!(
        s.send(
            "GET",
            "/settings",
            None,
            &Auth::default(),
            &[("authorization", &token)]
        )
        .await
        .status,
        403
    );
}

#[tokio::test]
async fn oidc_configuration_is_private_and_opt_in() {
    let s = Server::new();
    let a = s.set_up().await;
    assert_eq!(
        s.get("/auth/oidc", &Auth::default()).await.json["enabled"],
        false
    );
    assert_eq!(s.get("/settings/oidc", &Auth::default()).await.status, 401);
    let mut invalid = provider(false);
    invalid["issuer"] = json!("http://example.test");
    assert_eq!(
        s.send("PUT", "/settings/oidc", Some(invalid), &a, &[])
            .await
            .status,
        400
    );
    assert_eq!(
        s.send("PUT", "/settings/oidc", Some(provider(false)), &a, &[])
            .await
            .status,
        204
    );
    assert!(
        !s.get("/settings/oidc", &a)
            .await
            .json
            .to_string()
            .contains("guest-only")
    );
    assert_eq!(
        s.get("/auth/oidc", &Auth::default()).await.json["enabled"],
        true
    );
    let bytes: Vec<u8> = s
        .state
        .store
        .run(|db| Ok(db.query_row("SELECT sealed FROM oidc_config", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert!(!bytes.windows(10).any(|w| w == b"guest-only"));
    assert_eq!(
        s.send("PUT", "/settings/oidc", Some(Value::Null), &a, &[])
            .await
            .status,
        204
    );
    assert_eq!(s.login("anna", PASSWORD).await.status, 200);
}

fn provider(auto: bool) -> Value {
    json!({"issuer":"https://id.example.test:9444","origin":"https://tower.local","clientId":"dashboard","secret":"guest-only","scopes":"openid profile groups","claim":"groups","adminValue":"ops","memberValue":"team","autoCreate":auto,"links":[{"subject":"user-a","account":"anna"}]})
}

fn provider_get(url: &str) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    agent
        .get(url)
        .call()
        .ok()?
        .headers()
        .get("location")?
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[tokio::test]
#[ignore = "requires isolated KVM identity provider"]
async fn oidc_guest() {
    let s = Server::new();
    let admin = s.set_up().await;
    let none = Auth::default();
    assert_eq!(
        s.send("PUT", "/settings/oidc", Some(provider(false)), &admin, &[])
            .await
            .status,
        204
    );
    let mut previous_admin = String::new();
    for mode in [
        "nonce",
        "iss",
        "aud",
        "signature",
        "expiry",
        "unknown",
        "unmapped",
        "ok",
        "member",
        "auto",
    ] {
        if mode == "auto" {
            assert_eq!(
                s.send("PUT", "/settings/oidc", Some(provider(true)), &admin, &[])
                    .await
                    .status,
                204
            );
        }
        let start = s.get("/auth/oidc/start", &none).await;
        assert_eq!(start.status, 303, "start {}", start.json);
        let location = start.headers["location"].to_str().unwrap();
        assert!(location.contains("code_challenge_method=S256"));
        let cookie = start.headers["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let test = if mode == "auto" { "unknown" } else { mode };
        let redirect = provider_get(&format!("{location}&test={test}")).expect("authorization");
        let path = redirect.strip_prefix("https://tower.local/api/v1").unwrap();
        let h = [("cookie", cookie)];
        let wrong = path.replace("state=", "state=changed");
        assert_eq!(
            s.send("GET", &wrong, None, &none, &h).await.headers["location"],
            "/?sso=failed"
        );
        assert_eq!(s.get(path, &none).await.headers["location"], "/?sso=failed");
        let callback = s.send("GET", path, None, &none, &h).await;
        assert_eq!(
            s.send("GET", path, None, &none, &h).await.headers["location"],
            "/?sso=failed"
        );
        if !matches!(mode, "ok" | "member" | "auto") {
            assert_eq!(callback.headers["location"], "/?sso=failed", "{mode}");
            continue;
        }
        assert_eq!(callback.headers["location"], "/", "{mode}");
        let session = callback
            .headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|s| s.starts_with(COOKIE))
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let auth = [("cookie", session)];
        if mode == "ok" {
            previous_admin = session.to_owned();
        } else if mode == "member" {
            let old = [("cookie", previous_admin.as_str())];
            assert_eq!(
                s.send("GET", "/session", None, &none, &old).await.status,
                401
            );
            assert_eq!(s.get("/keys", &admin).await.status, 200);
        }
        assert_eq!(s.send("GET", "/keys", None, &none, &auth).await.status, 403);
        let view = s.send("GET", "/session", None, &none, &auth).await.json;
        assert_eq!(
            view["account"]["role"],
            if mode == "member" { "member" } else { "admin" }
        );
        assert_eq!(view["account"]["name"] == "anna", mode != "auto");
        assert_eq!(
            s.send("GET", "/settings/oidc", None, &none, &auth)
                .await
                .status,
            403
        );
        if mode == "auto" {
            assert_eq!(
                s.send("PUT", "/settings/oidc", Some(provider(false)), &admin, &[])
                    .await
                    .status,
                204
            );
            assert_eq!(
                s.send("GET", "/session", None, &none, &auth).await.status,
                401
            );
        }
        println!("OIDC_OK {mode}");
    }
    let _ = provider_get("https://id.example.test:9444/stop");
    assert_eq!(
        s.get("/auth/oidc/start", &none).await.headers["location"],
        "/?sso=failed"
    );
    assert_eq!(s.login("anna", PASSWORD).await.status, 200);
    println!("LOCAL_FALLBACK_OK");
}

#[tokio::test]
async fn account_controls_are_scoped_and_role_changes_end_sessions() {
    let s = Server::new();
    let admin = s.set_up().await;
    let account = s
        .post(
            "/accounts",
            json!({"name":"ben","password":PASSWORD,"role":"member"}),
            &admin,
        )
        .await;
    assert_eq!(account.status, 201);
    let first = signed_in(&s.login("ben", PASSWORD).await);
    s.advance(1);
    let second = signed_in(&s.login("ben", PASSWORD).await);
    let list = "/accounts/ben/sessions";
    assert_eq!(s.get(list, &first).await.status, 403);
    let sessions = s.get(list, &admin).await.json;
    assert_eq!(sessions.as_array().unwrap().len(), 2);
    let id = sessions[0]["id"].as_str().unwrap();
    assert_eq!(
        s.send(
            "DELETE",
            &format!("/accounts/anna/sessions/{id}"),
            None,
            &admin,
            &[]
        )
        .await
        .status,
        404
    );
    assert_eq!(
        s.send("DELETE", &format!("{list}/{id}"), None, &admin, &[])
            .await
            .status,
        204
    );
    assert_eq!(s.get("/session", &second).await.status, 401);
    assert_eq!(s.get("/session", &first).await.status, 200);
    let role = "/accounts/ben/role";
    let promote = json!({"uid128":account.json["uid128"],"role":"admin"});
    assert_eq!(s.post(role, promote.clone(), &first).await.status, 403);
    assert_eq!(
        s.post(role, json!({"uid128":"changed","role":"admin"}), &admin)
            .await
            .status,
        404
    );
    let me = s.get("/session", &admin).await.json;
    assert_eq!(
        s.post(
            "/accounts/anna/role",
            json!({"uid128":me["account"]["uid128"],"role":"member"}),
            &admin
        )
        .await
        .status,
        403
    );
    assert_eq!(s.post(role, promote, &admin).await.status, 204);
    assert_eq!(s.get("/session", &first).await.status, 401);
    let elevated = signed_in(&s.login("ben", PASSWORD).await);
    for scope in ["read", "admin"] {
        let key = json!({"label":scope,"scope":scope,"days":7});
        assert_eq!(s.post("/keys", key, &elevated).await.status, 200);
    }
    assert_eq!(s.get(list, &elevated).await.status, 200);
    assert_eq!(
        s.post(
            role,
            json!({"uid128":account.json["uid128"],"role":"member"}),
            &admin
        )
        .await
        .status,
        204
    );
    assert_eq!(s.get("/session", &elevated).await.status, 401);
    let left = s.get("/accounts/ben/access", &admin).await.json;
    assert_eq!(left["keys"], json!(["read"]));
}

/// Reads a response to its end, or to the point where it is cut off.
async fn drain(mut body: Body) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("the response must end");
        match frame {
            None => return (bytes, true),
            Some(Err(_)) => return (bytes, false),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    bytes.extend_from_slice(&data);
                }
            }
        }
    }
}

#[tokio::test]
async fn event_streams_close_when_the_session_ends() {
    let s = Server::new();
    let admin = s.set_up().await;
    let bob = s
        .post(
            "/accounts",
            json!({"name":"bob","password":PASSWORD,"role":"admin"}),
            &admin,
        )
        .await;
    for (path, change) in [
        ("/accounts/bob/password", json!({"password": PASSWORD})),
        (
            "/accounts/bob/role",
            json!({"uid128":bob.json["uid128"],"role":"member"}),
        ),
    ] {
        let auth = signed_in(&s.login("bob", PASSWORD).await);
        let events = s.open("GET", "/events", Body::empty(), &auth).await;
        assert_eq!(events.status(), StatusCode::OK);
        assert_eq!(s.post(path, change, &admin).await.status, 204);
        drain(events.into_body()).await;
    }
}

#[tokio::test]
async fn password_reset_keeps_devices_and_keys_unless_asked() {
    let mut s = Server::new();
    s.state.system = Arc::new(Files::default());
    let admin = s.set_up().await;
    s.post(
        "/accounts",
        json!({"name":"bob","password":PASSWORD,"role":"admin"}),
        &admin,
    )
    .await;
    let bob = signed_in(&s.login("bob", PASSWORD).await);
    let key = json!({"label":"ci","scope":"admin","days":7});
    assert_eq!(s.post("/keys", key, &bob).await.status, 200);
    s.state
        .store
        .run(|conn| {
            conn.execute(
                "INSERT INTO devices (id, account_id, name, features, cert_sha256, paired_at)
                 SELECT 'dev-bob', id, 'Laptop', 'notifications', ?1, 1
                 FROM accounts WHERE name = 'bob'",
                [[7_u8; 32].as_slice()],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let mut events = Request::get("/api/v1/device/events")
        .body(Body::empty())
        .unwrap();
    events
        .extensions_mut()
        .insert(PeerCertificate(Some([7; 32])));
    let events = router(s.state.clone()).oneshot(events).await.unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    drop(events);
    tokio::time::timeout(Duration::from_secs(5), async {
        while s.state.updates.receiver_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a device that disconnects must not leave a listener behind");

    // Nothing answers for the sandboxes here. The rest is done all the same.
    let access = "/accounts/bob/access";
    for (request, answer, left) in [
        (
            json!({"password": PASSWORD}),
            (204, Value::Null),
            json!({"devices":["Laptop"],"keys":["ci"],"sandboxKeys":null}),
        ),
        (
            json!({"password": PASSWORD, "endAccess": true}),
            (409, json!("sandbox-keys-not-removed")),
            json!({"devices":[],"keys":[],"sandboxKeys":null}),
        ),
    ] {
        let reset = s.post("/accounts/bob/password", request, &admin).await;
        assert_eq!((reset.status.as_u16(), reset.json["code"].clone()), answer);
        assert_eq!(s.get(access, &admin).await.json, left);
    }
    assert_eq!(s.get("/session", &bob).await.status, 401);
}

/// One share holding one large file; records the actions it is asked for.
#[derive(Default)]
struct Files(Arc<std::sync::Mutex<Vec<String>>>);

const LARGE: usize = 4 * 1024 * 1024;

/// What is under `endless` can't arrive before a sign-out stops it.
fn size(params: &Value) -> usize {
    let path = params["path"].as_str().unwrap_or_default();
    if path.starts_with("endless") {
        1 << 40
    } else {
        LARGE
    }
}

impl SystemClient for Files {
    fn call(&self, call: Call) -> QueryFuture<'_> {
        Box::pin(async move {
            let Call::Files { action, params, .. } = call else {
                return Ok(json!({}));
            };
            self.0.lock().unwrap().push(action.clone());
            Ok(match action.as_str() {
                "list" => json!({
                    "entries": [{"name":"large.bin","kind":"file","size":size(&params)}],
                    "next": null
                }),
                _ => json!({}),
            })
        })
    }

    fn open_file<'a>(&'a self, _: &'a str, mode: &'a str, params: Value) -> OpenedFuture<'a> {
        Box::pin(async move {
            let file = tempfile::tempfile().unwrap();
            if mode == "read" {
                file.set_len(size(&params) as u64).unwrap();
            }
            Ok((
                file.into(),
                json!({"name":"large.bin","size":size(&params),"temp":".enzimos-upload-1"}),
            ))
        })
    }
}

#[tokio::test]
async fn transfers_finish_and_stop_when_the_session_ends() {
    let mut s = Server::new();
    let files = Files::default();
    let actions = files.0.clone();
    s.state.system = Arc::new(files);
    s.set_up().await;
    for (path, endless) in [
        (
            "/files/photos/download?path=large.bin",
            "/files/photos/download?path=endless.bin",
        ),
        (
            "/files/photos/archive?path=album",
            "/files/photos/archive?path=endless",
        ),
    ] {
        let auth = signed_in(&s.login("anna", PASSWORD).await);
        let whole = s.open("GET", path, Body::empty(), &auth).await;
        assert_eq!(whole.status(), StatusCode::OK);
        let (bytes, complete) = drain(whole.into_body()).await;
        assert!(complete && bytes.len() >= LARGE, "{path}");

        let cut = s.open("GET", endless, Body::empty(), &auth).await;
        let mut body = cut.into_body();
        body.frame().await.unwrap().unwrap();
        assert_eq!(s.post("/auth/logout", json!({}), &auth).await.status, 204);
        let cut_off = async {
            loop {
                match body.frame().await {
                    Some(Ok(_)) => {}
                    end => break end.is_some(),
                }
            }
        };
        let cut_off = tokio::time::timeout(Duration::from_secs(30), cut_off).await;
        assert_eq!(cut_off, Ok(true), "{endless}");
    }

    let auth = signed_in(&s.login("anna", PASSWORD).await);
    let (chunks, body) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(1);
    let body = Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(body));
    let upload = s.open(
        "POST",
        "/files/photos/upload?path=album&name=new.bin",
        body,
        &auth,
    );
    let sign_out = async {
        for _ in 0..3 {
            chunks.send(Ok(vec![1; 1024])).await.unwrap();
        }
        assert_eq!(s.post("/auth/logout", json!({}), &auth).await.status, 204);
    };
    let (reply, ()) = tokio::join!(upload, sign_out);
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !actions.lock().unwrap().contains(&"discard".to_owned()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the unfinished file must be discarded");
    assert!(!actions.lock().unwrap().contains(&"commit".to_owned()));
}

#[tokio::test]
async fn devices_cannot_widen_their_own_features() {
    let mut s = Server::new();
    s.state.system = Arc::new(Files::default());
    let admin = s.set_up().await;
    s.post(
        "/accounts",
        json!({"name":"ben","password":PASSWORD,"role":"member"}),
        &admin,
    )
    .await;
    s.state
        .store
        .run(|conn| {
            for (id, name, features, cert) in [
                ("laptop", "ben", "ai", [1_u8; 32]),
                ("server", "anna", "peer", [2; 32]),
                ("odd", "ben", "peer", [3; 32]),
            ] {
                conn.execute(
                    "INSERT INTO devices (id, account_id, name, features, cert_sha256, paired_at)
                     SELECT ?1, id, ?1, ?3, ?4, 1 FROM accounts WHERE name = ?2",
                    rusqlite::params![id, name, features, cert.as_slice()],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let device = async |cert: u8, method: &str, path: &str, features: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "features": features }).to_string()))
            .unwrap();
        req.extensions_mut()
            .insert(PeerCertificate(Some([cert; 32])));
        let status = router(s.state.clone()).oneshot(req).await.unwrap().status();
        status.as_u16()
    };
    let path = "/device/features";

    assert_eq!(device(1, "PUT", path, json!(["peer"])).await, 403);
    assert_eq!(device(2, "PUT", path, json!(["peer", "files"])).await, 403);
    assert_eq!(device(2, "PUT", path, json!([])).await, 403);
    assert_eq!(device(2, "GET", "/peer/summary", json!([])).await, 200);
    assert_eq!(device(3, "GET", "/peer/summary", json!([])).await, 403);

    assert_eq!(device(1, "PUT", path, json!([])).await, 200);
    assert_eq!(device(1, "PUT", path, json!(["ai"])).await, 200);
    let access = "/ai/devices/laptop";
    for (allowed, status) in [(false, 403), (true, 200)] {
        // The answer needs the AI service; the decision is stored before it.
        s.send(
            "PUT",
            access,
            Some(json!({ "allowed": allowed })),
            &admin,
            &[],
        )
        .await;
        assert_eq!(device(1, "PUT", path, json!(["ai"])).await, status);
    }
}
