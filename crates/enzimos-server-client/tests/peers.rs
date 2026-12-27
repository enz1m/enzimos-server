//! Linking servers through their APIs, over real HTTPS.

mod common;

use common::Server;
use enzimos_server_protocol::{DeviceFeature, Peer, PeerList, PeerState};
use serde_json::json;

const PASSWORD: &str = "correct horse battery";

fn fingerprint(server: &Server) -> String {
    enzimos_server_client::client::fingerprint(&server.pki.ca_pem().unwrap()).unwrap()
}

fn address(server: &Server) -> String {
    format!("localhost:{}", server.addr.port())
}

/// Links `from` to `to` with the code `to` shows; returns `from`'s answer.
async fn link(from: &Server, to: &Server) -> Peer {
    let started = from
        .admin(
            "POST",
            "/api/v1/peers/join",
            Some(
                json!({"address": address(to), "caFingerprint":fingerprint(to), "name": "anna", "password": PASSWORD}),
            ),
        )
        .await;
    let (_, code) = to.pending_code().await;
    let join = started["joinId"].as_str().unwrap();
    serde_json::from_value(
        from.admin(
            "POST",
            &format!("/api/v1/peers/join/{join}"),
            Some(json!({"code": code})),
        )
        .await,
    )
    .unwrap()
}

async fn peers(server: &Server) -> PeerList {
    serde_json::from_value(server.admin("GET", "/api/v1/peers", None).await).unwrap()
}

#[tokio::test]
async fn incorrect_pins_and_codes_leave_no_peer_or_pending_credentials() {
    let source = Server::start_named("source").await;
    let target = Server::start_named("target").await;
    let (status, _) = source
        .admin_raw(
            "POST",
            "/api/v1/peers/join",
            Some(json!({
                "address":address(&target),"caFingerprint":fingerprint(&source),"name":"anna","password":PASSWORD
            })),
        )
        .await;
    assert_ne!(status, 200);
    assert_ne!(status, 201);
    assert!(target.devices().await.pending.is_empty());
    assert!(peers(&source).await.peers.is_empty());
    a_wrong_code_links_nothing().await;
}

#[tokio::test]
async fn two_servers_link_see_each_other_and_unlink() {
    let demo1 = Server::start_named("demo1").await;
    let backup = Server::start_named("backup-box").await;

    let peer = link(&backup, &demo1).await;
    assert_eq!(peer.name, "demo1");
    assert_eq!(peer.state, PeerState::Online);
    assert_eq!(peer.summary.as_ref().unwrap().name, "demo1");
    assert_eq!(peer.linked_by, "anna");

    // Each server sees the other; neither lists it as a device, and the code
    // made for the link back was never shown.
    for (server, this, other) in [
        (&demo1, "demo1", "backup-box"),
        (&backup, "backup-box", "demo1"),
    ] {
        let list = peers(server).await;
        assert_eq!(list.this.name, this);
        assert_eq!(list.peers.len(), 1, "{this}");
        assert_eq!(list.peers[0].name, other);
        assert_eq!(list.peers[0].state, PeerState::Online, "{this}");
        assert_eq!(list.peers[0].summary.as_ref().unwrap().name, other);
        let devices = server.devices().await;
        assert!(devices.devices.is_empty(), "{this}: {:?}", devices.devices);
        assert!(devices.pending.is_empty(), "{this}: {:?}", devices.pending);
    }

    let (status, body) = backup
        .admin_raw(
            "POST",
            "/api/v1/peers/join",
            Some(json!({"address": address(&demo1), "caFingerprint":fingerprint(&demo1), "name": "anna", "password": PASSWORD})),
        )
        .await;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&body));

    let id = peers(&demo1).await.peers[0].id.clone();
    demo1
        .admin("DELETE", &format!("/api/v1/peers/{id}"), None)
        .await;
    assert!(peers(&demo1).await.peers.is_empty());
    assert!(peers(&backup).await.peers.is_empty());
}

async fn a_wrong_code_links_nothing() {
    let demo1 = Server::start_named("demo1").await;
    let other = Server::start_named("nas").await;
    let started = other
        .admin(
            "POST",
            "/api/v1/peers/join",
            Some(json!({"address": address(&demo1), "caFingerprint":fingerprint(&demo1), "name": "anna", "password": PASSWORD})),
        )
        .await;
    let (_, code) = demo1.pending_code().await;
    let wrong = if code.starts_with('0') {
        "111111"
    } else {
        "000000"
    };
    let (status, _) = other
        .admin_raw(
            "POST",
            &format!("/api/v1/peers/join/{}", started["joinId"].as_str().unwrap()),
            Some(json!({"code": wrong})),
        )
        .await;
    assert_eq!(status, 403);
    assert!(peers(&demo1).await.peers.is_empty());
    assert!(peers(&other).await.peers.is_empty());
    assert!(demo1.devices().await.devices.is_empty());
}

#[tokio::test]
async fn a_desktop_cannot_pair_as_a_server() {
    let demo1 = Server::start_named("demo1").await;
    let port = demo1.addr.port();
    let pairing = enzimos_server_client::start("localhost", port, "anna", PASSWORD, None, "laptop")
        .await
        .unwrap();
    let (_, code) = demo1.pending_code().await;
    let refused = enzimos_server_client::finish(pairing, &code, &[DeviceFeature::Peer]).await;
    assert!(
        matches!(
            refused,
            Err(enzimos_server_client::Error::Refused { status: 403, .. })
        ),
        "{refused:?}"
    );
    let pairing = enzimos_server_client::start_with(
        "localhost",
        port,
        "anna",
        PASSWORD,
        None,
        "nas",
        Some(&fingerprint(&demo1)),
    )
    .await
    .unwrap();
    let (_, code) = demo1.pending_code().await;
    let refused = enzimos_server_client::finish(pairing, &code, &[DeviceFeature::Backups]).await;
    assert!(
        matches!(
            refused,
            Err(enzimos_server_client::Error::Refused { status: 403, .. })
        ),
        "{refused:?}"
    );
    let pairing = enzimos_server_client::start("localhost", port, "anna", PASSWORD, None, "laptop")
        .await
        .unwrap();
    let (_, code) = demo1.pending_code().await;
    let desktop = enzimos_server_client::finish(pairing, &code, &[DeviceFeature::Backups])
        .await
        .unwrap();
    let client = desktop.client().unwrap();
    let summary = client
        .json::<serde_json::Value>("GET", "/api/v1/peer/summary", None::<&()>)
        .await;
    assert!(
        matches!(
            summary,
            Err(enzimos_server_client::Error::Refused { status: 403, .. })
        ),
        "{summary:?}"
    );
    let offers = client
        .json::<serde_json::Value>(
            "POST",
            "/api/v1/peer/replication",
            Some(&json!({"action":"offers"})),
        )
        .await;
    assert!(matches!(
        offers,
        Err(enzimos_server_client::Error::Refused { status: 403, .. })
    ));
    let back = client
        .json::<serde_json::Value>(
            "POST",
            "/api/v1/peer/link-back",
            Some(&json!({"host": "localhost", "port": port, "pairingId": "x", "caFingerprint":fingerprint(&demo1), "code": "123456"})),
        )
        .await;
    assert!(
        matches!(
            back,
            Err(enzimos_server_client::Error::Refused { status: 403, .. })
        ),
        "{back:?}"
    );
    assert!(peers(&demo1).await.peers.is_empty());
}
