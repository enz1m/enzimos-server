//! End-to-end sign-in flows against the real router with an in-memory store.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use enzimos_server_api::auth::{COOKIE, IDLE_SECONDS, totp};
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
        Self { state, time }
    }

    fn advance(&self, seconds: i64) {
        self.time.fetch_add(seconds, Ordering::SeqCst);
    }

    fn now(&self) -> i64 {
        self.time.load(Ordering::SeqCst)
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
    assert_eq!(
        server.get("/health", &Auth::default()).await.json["setupRequired"],
        true
    );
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
    assert_eq!(
        server.get("/health", &Auth::default()).await.json["setupRequired"],
        false
    );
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

#[tokio::test]
async fn sign_ins_are_audited() {
    let server = Server::new();
    server.set_up().await;
    server.login("anna", "wrong wrong wrong").await;
    let actions = server
        .state
        .store
        .run(|conn| store::audit_actions(conn))
        .await
        .unwrap();
    assert_eq!(
        actions,
        vec![
            ("setup".into(), "ok".into()),
            ("sign-in".into(), "ok".into()),
            ("sign-in".into(), "wrong-password".into())
        ]
    );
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
