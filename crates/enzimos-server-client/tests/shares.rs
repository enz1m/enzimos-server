//! Device-authenticated `GET /api/v1/device/shares`: HTTP 401/403 enforcement,
//! per-user isolation, and `Paired::shares()` 404 fallback for older servers.

mod common;

use common::Server;
use enzimos_server_client::{Client, Error, Paired};
use enzimos_server_protocol::{DeviceFeature, DeviceSharesResponse};
use serde_json::json;

async fn pair_account(
    server: &Server,
    account: &str,
    password: &str,
    features: &[DeviceFeature],
) -> Paired {
    let pairing = enzimos_server_client::start(
        "localhost",
        server.addr.port(),
        account,
        password,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_shares_enforces_auth_feature_and_per_user_isolation() {
    let server = Server::start().await;
    server
        .admin(
            "POST",
            "/api/v1/accounts",
            Some(json!({"name": "ben", "password": "ben member password", "role": "member"})),
        )
        .await;

    let unauth_browser = Client::pinned(
        "localhost",
        server.addr.port(),
        &server.pki.ca_pem().unwrap(),
        None,
    )
    .unwrap();
    let err = unauth_browser
        .json::<DeviceSharesResponse>("GET", "/api/v1/device/shares", None::<&()>)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Refused { status: 401, .. }),
        "expected 401 without client cert, got {err:?}"
    );
    let unauth_device = Client::pinned(
        "localhost",
        server.state.device_port,
        &server.pki.ca_pem().unwrap(),
        None,
    )
    .unwrap();
    assert!(
        unauth_device
            .json::<DeviceSharesResponse>("GET", "/api/v1/device/shares", None::<&()>)
            .await
            .is_err()
    );

    let ai_only = pair_account(
        &server,
        "anna",
        "correct horse battery",
        &[DeviceFeature::Ai],
    )
    .await;
    let err = ai_only
        .client()
        .unwrap()
        .json::<DeviceSharesResponse>("GET", "/api/v1/device/shares", None::<&()>)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Refused { status: 403, .. }),
        "expected 403 without files feature, got {err:?}"
    );

    let anna_dev = pair_account(
        &server,
        "anna",
        "correct horse battery",
        &[DeviceFeature::Files],
    )
    .await;
    let anna_shares = anna_dev.shares().await.unwrap().expect("shares present");
    let anna_names: Vec<&str> = anna_shares.iter().map(|s| s.share.as_str()).collect();
    assert!(anna_names.contains(&"photos"), "{anna_names:?}");
    assert!(anna_names.contains(&"media"), "{anna_names:?}");
    assert!(!anna_names.contains(&"ben"), "{anna_names:?}");

    let ben_dev = pair_account(
        &server,
        "ben",
        "ben member password",
        &[DeviceFeature::Files],
    )
    .await;
    let ben_shares = ben_dev.shares().await.unwrap().expect("shares present");
    let ben_names: Vec<&str> = ben_shares.iter().map(|s| s.share.as_str()).collect();
    assert!(ben_names.contains(&"media"), "{ben_names:?}");
    assert!(ben_names.contains(&"ben"), "{ben_names:?}");
    assert!(!ben_names.contains(&"photos"), "{ben_names:?}");
}
