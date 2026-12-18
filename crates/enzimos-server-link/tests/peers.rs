//! Linking servers through their APIs, over real HTTPS.

mod common;

use common::Server;
use enzimos_server_protocol::{DeviceFeature, Peer, PeerList, PeerState};
use serde_json::json;

const PASSWORD: &str = "correct horse battery";

fn fingerprint(server: &Server) -> String {
    enzimos_server_link::client::fingerprint(&server.pki.ca_pem().unwrap()).unwrap()
}

#[tokio::test]
async fn wrong_pin_never_starts_credential_exchange() {
    let source = Server::start_named("source").await;
    let target = Server::start_named("target").await;
    let (status,_) = source.admin_raw("POST","/api/v1/peers/join",Some(json!({
        "address":address(&target),"caFingerprint":fingerprint(&source),"name":"anna","password":PASSWORD
    }))).await;
    assert_ne!(status, 200);
    assert_ne!(status, 201);
    assert!(target.devices().await.pending.is_empty());
    assert!(peers(&source).await.peers.is_empty());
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
            Some(json!({"address": address(to), "caFingerprint":fingerprint(to), "name": "anna", "password": PASSWORD})),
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
async fn two_servers_link_see_each_other_and_unlink() {
    let tower = Server::start_named("tower").await;
    let backup = Server::start_named("backup-box").await;

    let peer = link(&backup, &tower).await;
    assert_eq!(peer.name, "tower");
    assert_eq!(peer.state, PeerState::Online);
    assert_eq!(peer.summary.as_ref().unwrap().name, "tower");
    assert_eq!(peer.linked_by, "anna");

    // Each server sees the other; neither lists it as a device, and the code
    // made for the link back was never shown.
    for (server, this, other) in [
        (&tower, "tower", "backup-box"),
        (&backup, "backup-box", "tower"),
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

    // A second link to the same server is refused.
    let (status, body) = backup
        .admin_raw(
            "POST",
            "/api/v1/peers/join",
            Some(json!({"address": address(&tower), "caFingerprint":fingerprint(&tower), "name": "anna", "password": PASSWORD})),
        )
        .await;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&body));

    // Unlinking on one side ends it on both.
    let id = peers(&tower).await.peers[0].id.clone();
    tower
        .admin("DELETE", &format!("/api/v1/peers/{id}"), None)
        .await;
    assert!(peers(&tower).await.peers.is_empty());
    assert!(peers(&backup).await.peers.is_empty());
}

#[tokio::test]
async fn a_wrong_code_links_nothing() {
    let tower = Server::start_named("tower").await;
    let other = Server::start_named("nas").await;
    let started = other
        .admin(
            "POST",
            "/api/v1/peers/join",
            Some(json!({"address": address(&tower), "caFingerprint":fingerprint(&tower), "name": "anna", "password": PASSWORD})),
        )
        .await;
    let (_, code) = tower.pending_code().await;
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
    assert!(peers(&tower).await.peers.is_empty());
    assert!(peers(&other).await.peers.is_empty());
    assert!(tower.devices().await.devices.is_empty());
}

#[tokio::test]
async fn servers_with_one_name_are_not_linked() {
    let tower = Server::start_named("tower").await;
    let twin = Server::start_named("tower").await;
    let (status, body) = twin
        .admin_raw(
            "POST",
            "/api/v1/peers/join",
            Some(json!({"address": address(&tower), "caFingerprint":fingerprint(&tower), "name": "anna", "password": PASSWORD})),
        )
        .await;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("same-name"));
}

#[tokio::test]
async fn a_desktop_cannot_pair_as_a_server() {
    let tower = Server::start_named("tower").await;
    let port = tower.addr.port();
    // A desktop's pairing asks for the peer feature: refused at the end.
    let pairing = enzimos_server_link::start("localhost", port, "anna", PASSWORD, None, "laptop")
        .await
        .unwrap();
    let (_, code) = tower.pending_code().await;
    let refused = enzimos_server_link::finish(pairing, &code, &[DeviceFeature::Peer]).await;
    assert!(
        matches!(
            refused,
            Err(enzimos_server_link::Error::Refused { status: 403, .. })
        ),
        "{refused:?}"
    );
    // A server link that asks for desktop features is refused too.
    let pairing = enzimos_server_link::start_with(
        "localhost",
        port,
        "anna",
        PASSWORD,
        None,
        "nas",
        Some(&fingerprint(&tower)),
    )
    .await
    .unwrap();
    let (_, code) = tower.pending_code().await;
    let refused = enzimos_server_link::finish(pairing, &code, &[DeviceFeature::Backups]).await;
    assert!(
        matches!(
            refused,
            Err(enzimos_server_link::Error::Refused { status: 403, .. })
        ),
        "{refused:?}"
    );
    // A paired desktop cannot read a server's summary or ask it to link back.
    let pairing = enzimos_server_link::start("localhost", port, "anna", PASSWORD, None, "laptop")
        .await
        .unwrap();
    let (_, code) = tower.pending_code().await;
    let desktop = enzimos_server_link::finish(pairing, &code, &[DeviceFeature::Backups])
        .await
        .unwrap();
    let client = desktop.client().unwrap();
    let summary = client
        .json::<serde_json::Value>("GET", "/api/v1/peer/summary", None::<&()>)
        .await;
    assert!(
        matches!(
            summary,
            Err(enzimos_server_link::Error::Refused { status: 403, .. })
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
        Err(enzimos_server_link::Error::Refused { status: 403, .. })
    ));
    let back = client
        .json::<serde_json::Value>(
            "POST",
            "/api/v1/peer/link-back",
            Some(&json!({"host": "localhost", "port": port, "pairingId": "x", "caFingerprint":fingerprint(&tower), "code": "123456"})),
        )
        .await;
    assert!(
        matches!(
            back,
            Err(enzimos_server_link::Error::Refused { status: 403, .. })
        ),
        "{back:?}"
    );
    assert!(peers(&tower).await.peers.is_empty());
}

#[tokio::test]
async fn a_full_replication_frame_fits_only_the_peer_route() {
    use enzimos_server_api::store;
    let source = Server::start_named("tower").await;
    let sink = Server::start_named("backup-box").await;
    link(&source, &sink).await;
    let row = source
        .state
        .store
        .run(|db| store::peers(db))
        .await
        .unwrap()
        .pop()
        .unwrap();
    let fixture: enzimos_server_link::Paired =
        serde_json::from_slice(&source.state.sealer.open_sealed(&row.paired_sealed).unwrap())
            .unwrap();
    let client = fixture.client().unwrap();
    sink.system.set("replication", json!({"accepted":true}));
    let payload = json!({"action":"write","seq":0,"target":"a".repeat(32),"tx":{"id":"b".repeat(32),"generation":"c".repeat(32),"end":42,"base":null,"created":123},"data":"A".repeat((256usize*1024).div_ceil(3)*4)});
    let route = "/api/v1/peer/replication";
    let response = client
        .send("POST", route, Some(serde_json::to_vec(&payload).unwrap()))
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .send(
            "POST",
            route,
            Some(
                serde_json::to_vec(&json!({"action":"write","data":"A".repeat(384*1024)})).unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 413);
    assert_eq!(
        sink.admin_raw("POST", "/api/v1/replication", Some(payload))
            .await
            .0,
        413
    );
}
