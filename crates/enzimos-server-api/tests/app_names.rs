//! An app's HTTPS name: its own certificate, its own responses, upgrades.

use std::collections::HashMap;
use std::sync::Arc;

use enzimos_server_api::serve::certified_key;
use enzimos_server_api::tls::{Identity, Pki};
use enzimos_server_api::{AppState, router};
use rustls::pki_types::ServerName;
use rustls::pki_types::pem::PemObject;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A tiny app: answers GET / with its own page and headers, and switches
/// protocols for an upgrade, then echoes what it receives.
async fn app() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
                if request.contains("upgrade: websocket") {
                    socket
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    loop {
                        let n = socket.read(&mut buffer).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        socket.write_all(&buffer[..n]).await.unwrap();
                    }
                } else {
                    let host = request
                        .lines()
                        .find_map(|l| l.strip_prefix("host: "))
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    let proto = request
                        .lines()
                        .find_map(|l| l.strip_prefix("x-forwarded-proto: "))
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    let body = if request.starts_with("post /headers ") {
                        request.to_string()
                    } else {
                        format!("app page for {host} over {proto}")
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nX-Frame-Options: SAMEORIGIN\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serves_an_app_under_its_own_name() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let pki = Arc::new(Pki::new(dir.path()));
    let identity = Identity {
        hostname: "demo1".into(),
        addresses: vec![],
    };
    pki.ensure_current(&identity, time::OffsetDateTime::now_utc())
        .unwrap();
    let https = enzimos_server_api::serve::https_config(&pki, &identity).unwrap();
    let (certificates, config) = (https.certificates, https.browser);
    let (chain, key) = pki
        .issue_names(
            &["demo1-demo.local".into()],
            time::OffsetDateTime::now_utc(),
        )
        .unwrap();
    let state = AppState::for_tests(None)
        .0
        .with_pki(pki.clone())
        .with_certificates(certificates.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(enzimos_server_api::serve::serve(
        listener,
        config,
        router(state.clone()),
        std::future::pending(),
    ));

    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(
            rustls::pki_types::CertificateDer::from_pem_slice(pki.ca_pem().unwrap().as_bytes())
                .unwrap(),
        )
        .unwrap();
    roots
        .add(
            rustls::pki_types::CertificateDer::from_pem_slice(
                pki.apps_ca_pem(time::OffsetDateTime::now_utc())
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap(),
        )
        .unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let health = |sni: &'static str, host: &'static str| {
        let connector = connector.clone();
        async move {
            let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
            let mut tls = connector
                .connect(ServerName::try_from(sni).unwrap(), tcp)
                .await
                .unwrap();
            tls.write_all(
                format!("GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
            let mut response = String::new();
            tls.read_to_string(&mut response).await.unwrap();
            response
        }
    };
    for host in [
        "demo1-demo.local",
        "other.example",
        "deep.app.example.com",
        "192.168.10.11",
    ] {
        let response = health("localhost", host).await;
        assert!(response.starts_with("HTTP/1.1 421"), "{response}");
        assert!(response.ends_with("This address is not available on this server."));
    }
    for host in ["DEMO1.local:443", "[::1]:443", "127.0.0.1"] {
        assert!(health("localhost", host).await.starts_with("HTTP/1.1 200"));
    }
    certificates.set_names(HashMap::from([(
        "demo1-demo.local".to_owned(),
        Arc::new(certified_key(&chain, &key).unwrap()),
    )]));
    state.app_names.set(HashMap::from([(
        "demo1-demo.local".to_owned(),
        app().await,
    )]));
    assert!(
        health("demo1-demo.local", "localhost")
            .await
            .starts_with("HTTP/1.1 421")
    );
    let connect = || async {
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        connector
            .connect(ServerName::try_from("demo1-demo.local").unwrap(), tcp)
            .await
            .unwrap()
    };

    let mut tls = connect().await;
    tls.write_all(b"POST /headers HTTP/1.1\r\nHost: demo1-demo.local:8443\r\nX-Forwarded-Port: 80\r\nContent-Length: 0\r\nCookie: app=a=b; __Host-enzimos-session=secret1\r\nCookie: __Host-enzimos-session=secret2; __Host-enzimos-session-app=keep\r\nX-CSRF-Token: secret3\r\nAuthorization: Bearer app-token\r\nX-App: custom\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut response = String::new();
    tls.read_to_string(&mut response).await.unwrap();
    assert!(
        !response.contains("secret") && !response.contains("x-csrf-token"),
        "{response}"
    );
    for expected in [
        "\r\nhost: demo1-demo.local:8443\r\n",
        "x-forwarded-host: demo1-demo.local:8443",
        "x-forwarded-port: 8443",
        "app=a=b",
        "__host-enzimos-session-app=keep",
        "authorization: bearer app-token",
        "x-app: custom",
    ] {
        assert!(response.contains(expected), "{response}");
    }

    let mut tls = connect().await;
    tls.write_all(b"GET / HTTP/1.1\r\nHost: demo1-demo.local\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    tls.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("app page for demo1-demo.local over https"),
        "{response}"
    );
    let lower = response.to_ascii_lowercase();
    assert!(lower.contains("x-frame-options: sameorigin"), "{response}");
    assert!(!lower.contains("content-security-policy"), "{response}");

    let mut tls = connect().await;
    tls.write_all(
        b"GET /socket HTTP/1.1\r\nHost: demo1-demo.local\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    )
    .await
    .unwrap();
    let mut buffer = vec![0u8; 1024];
    let n = tls.read(&mut buffer).await.unwrap();
    let head = String::from_utf8_lossy(&buffer[..n]).into_owned();
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    tls.write_all(b"ping through the proxy").await.unwrap();
    let n = tls.read(&mut buffer).await.unwrap();
    assert_eq!(&buffer[..n], b"ping through the proxy");

    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut tls = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    tls.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    tls.read_to_string(&mut response).await.unwrap();
    assert!(response.contains("\"status\":\"ok\""), "{response}");
    assert!(
        response
            .to_ascii_lowercase()
            .contains("x-frame-options: deny")
    );
}
