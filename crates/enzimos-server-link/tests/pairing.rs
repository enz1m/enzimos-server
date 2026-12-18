//! Pairing between a real HTTPS server and the `enzimos-server-link` command
//! in its own process.

mod common;

use common::{Server, pair_command, read_paired};
use enzimos_server_link::Error;
use enzimos_server_protocol::DeviceFeature;
use serde_json::{Value, json};

#[tokio::test]
async fn pairs_in_another_process_and_uses_the_device_certificate() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tower.json");
    let (ok, err) = pair_command(&server, &file, None, &["files", "notifications"]).await;
    assert!(ok, "{err}");

    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut paired = read_paired(&file);
    assert_eq!(paired.info.credentials.share_user, "anna");
    let password = paired
        .info
        .credentials
        .share_password
        .clone()
        .expect("share password delivered");
    assert_eq!(password.len(), 29);
    let shares: Vec<(String, bool)> = paired
        .info
        .credentials
        .shares
        .iter()
        .map(|s| (s.name.clone(), s.read_only))
        .collect();
    assert_eq!(shares, [("photos".into(), false), ("media".into(), true)]);
    // Samba got the same password the device received.
    let calls = server.system.calls();
    assert!(calls.iter().any(|c| matches!(c, enzimos_server_api::system::Call::SetShareUser { name, password: p } if name == "anna" && *p == password)));

    // The device certificate works; no code remains on show.
    paired.refresh().await.unwrap();
    assert_eq!(paired.info.device.name, "anna-laptop");
    assert_eq!(
        paired.info.device.features,
        [DeviceFeature::Files, DeviceFeature::Notifications]
    );
    let list = server.devices().await;
    assert_eq!(list.devices.len(), 1);
    assert!(list.pending.is_empty());

    // Without the device certificate the device routes refuse.
    let anonymous = server.client();
    let refused = anonymous
        .json::<Value>("GET", "/api/v1/device", None::<&()>)
        .await;
    assert!(
        matches!(refused, Err(Error::Refused { status: 401, .. })),
        "{refused:?}"
    );
    // The device certificate is not a browser session.
    let refused = paired
        .client()
        .unwrap()
        .json::<Value>("GET", "/api/v1/accounts", None::<&()>)
        .await;
    assert!(
        matches!(refused, Err(Error::Refused { status: 401, .. })),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_wrong_code_fails_on_both_sides() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tower.json");
    let shown = {
        // Start in the command and type a different code.
        let (ok, err) = pair_command(&server, &file, Some("000000"), &["files"]).await;
        // A server code of 000000 is possible but unlikely enough to retry.
        if ok {
            return;
        }
        assert!(err.contains("code-mismatch"), "{err}");
        assert!(!file.exists());
        server.devices().await
    };
    assert!(shown.devices.is_empty());
    assert!(shown.pending.is_empty(), "the code was used up");

    // A desktop that ignores the server's proof is refused by the server.
    let pairing = enzimos_server_link::start(
        "localhost",
        server.addr.port(),
        "anna",
        "correct horse battery",
        None,
        "rogue",
    )
    .await
    .unwrap();
    let (_, code) = server.pending_code().await;
    let wrong = if code.replace(' ', "") == "123456" {
        "654321"
    } else {
        "123456"
    };
    let start = enzimos_server_pairing::DeviceStart::new(
        wrong,
        &pairing.pairing_id,
        pairing.ca_fingerprint(),
    )
    .unwrap();
    let client = server.client();
    let path = format!("/api/v1/pairing/{}", pairing.pairing_id);
    let answer: Value = client
        .json(
            "POST",
            &format!("{path}/exchange"),
            Some(&json!({"message": data_encoding::BASE64.encode(start.message())})),
        )
        .await
        .unwrap();
    let message = data_encoding::BASE64
        .decode(answer["message"].as_str().unwrap().as_bytes())
        .unwrap();
    let keys = start.keys_without_checking(&message).unwrap();
    let request = "not even a request";
    let refused = client
        .json::<Value>(
            "POST",
            &format!("{path}/finish"),
            Some(&json!({"request": request, "tag": data_encoding::BASE64.encode(&keys.confirm(request.as_bytes())), "features": []})),
        )
        .await;
    assert!(
        matches!(&refused, Err(Error::Refused { status: 403, code }) if code == "code-mismatch"),
        "{refused:?}"
    );
    assert!(server.devices().await.devices.is_empty());
}

#[tokio::test]
async fn one_guess_per_code() {
    let server = Server::start().await;
    let pairing = enzimos_server_link::start(
        "localhost",
        server.addr.port(),
        "anna",
        "correct horse battery",
        None,
        "laptop",
    )
    .await
    .unwrap();
    let client = server.client();
    let path = format!("/api/v1/pairing/{}/exchange", pairing.pairing_id);
    for expected in [200u16, 404] {
        let start = enzimos_server_pairing::DeviceStart::new(
            "111111",
            &pairing.pairing_id,
            pairing.ca_fingerprint(),
        )
        .unwrap();
        let result = client
            .json::<Value>(
                "POST",
                &path,
                Some(&json!({"message": data_encoding::BASE64.encode(start.message())})),
            )
            .await;
        match expected {
            200 => assert!(result.is_ok(), "{result:?}"),
            _ => assert!(
                matches!(result, Err(Error::Refused { status: 404, .. })),
                "{result:?}"
            ),
        }
    }
}

#[tokio::test]
async fn wrong_password_starts_nothing() {
    let server = Server::start().await;
    let result = enzimos_server_link::start(
        "localhost",
        server.addr.port(),
        "anna",
        "wrong",
        None,
        "laptop",
    )
    .await;
    assert!(
        matches!(&result, Err(Error::Refused { status: 401, code }) if code == "wrong-credentials"),
        "{:?}",
        result.err()
    );
    assert!(server.devices().await.pending.is_empty());
}

#[tokio::test]
async fn removing_a_device_revokes_it_and_rotates_the_share_password() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let laptop = dir.path().join("laptop.json");
    let desktop = dir.path().join("desktop.json");
    assert!(pair_command(&server, &laptop, None, &["files"]).await.0);
    assert!(pair_command(&server, &desktop, None, &["files"]).await.0);
    let laptop = read_paired(&laptop);
    let mut desktop = read_paired(&desktop);
    let before = desktop.info.credentials.share_password.clone().unwrap();
    assert_eq!(
        laptop.info.credentials.share_password.as_deref(),
        Some(before.as_str())
    );

    // The desktop listens for credential changes.
    let events = desktop
        .client()
        .unwrap()
        .send("GET", "/api/v1/device/events", None)
        .await
        .unwrap();
    assert_eq!(events.status(), 200);
    let mut body = events.into_body();

    server
        .admin(
            "DELETE",
            &format!("/api/v1/devices/{}", laptop.info.device.id),
            None,
        )
        .await;

    assert!(server.system.calls().iter().any(|c|matches!(c,enzimos_server_api::system::Call::VpnForgetDevice{device} if device==&laptop.info.device.id)));
    let refused = laptop
        .client()
        .unwrap()
        .json::<Value>("GET", "/api/v1/device", None::<&()>)
        .await;
    assert!(
        matches!(refused, Err(Error::Refused { status: 401, .. })),
        "{refused:?}"
    );

    use http_body_util::BodyExt;
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame())
        .await
        .expect("an event")
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(frame.data_ref().unwrap()).into_owned();
    assert!(text.contains("event: credentials"), "{text}");
    desktop.refresh().await.unwrap();
    let after = desktop.info.credentials.share_password.clone().unwrap();
    assert_ne!(before, after);
    assert_eq!(server.devices().await.devices.len(), 1);
}

#[tokio::test]
async fn a_pairing_can_be_cancelled_from_the_dashboard() {
    let server = Server::start().await;
    let pairing = enzimos_server_link::start(
        "localhost",
        server.addr.port(),
        "anna",
        "correct horse battery",
        None,
        "laptop",
    )
    .await
    .unwrap();
    let (id, code) = server.pending_code().await;
    assert_eq!(id, pairing.pairing_id);
    server
        .admin("DELETE", &format!("/api/v1/pairing/{id}"), None)
        .await;
    assert!(server.devices().await.pending.is_empty());
    let result = enzimos_server_link::finish(pairing, &code, &[]).await;
    assert!(
        matches!(&result, Err(Error::Refused { status: 404, code }) if code == "pairing-not-found"),
        "{:?}",
        result.err()
    );
    assert!(server.devices().await.devices.is_empty());
}

/// The CA a server makes can become a trust anchor on the computer: its name
/// constraints cover only the server's own names and private addresses.
#[tokio::test]
async fn the_servers_ca_is_limited_enough_to_trust() {
    let server = Server::start().await;
    let pem = server.pki.ca_pem().unwrap();
    let checked = enzimos_server_link::trust::check(&pem).unwrap();
    assert_eq!(checked.host, "tower");
}
