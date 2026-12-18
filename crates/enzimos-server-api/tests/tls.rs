//! The private CA: issuance, renewal, name constraints and a real HTTPS round trip.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use enzimos_server_api::tls::{Identity, LEAF_DAYS, Pki, RENEW_DAYS, Renewal};
use enzimos_server_api::{AppState, router};
use rustls::RootCertStore;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use time::{Duration, OffsetDateTime};

fn identity(addresses: &[&str]) -> Identity {
    Identity {
        hostname: "tower".into(),
        addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn certs(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn verifier(pki: &Pki) -> Arc<WebPkiServerVerifier> {
    let mut roots = RootCertStore::empty();
    roots
        .add(certs(pki.ca_pem().unwrap().as_bytes()).remove(0))
        .unwrap();
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .unwrap()
}

fn verify(
    pki: &Pki,
    chain_pem: &[u8],
    name: &str,
    at: OffsetDateTime,
) -> Result<(), rustls::Error> {
    let chain = certs(chain_pem);
    let time = UnixTime::since_unix_epoch(StdDuration::from_secs(at.unix_timestamp() as u64));
    let name = ServerName::try_from(name.to_owned()).unwrap();
    verifier(pki)
        .verify_server_cert(&chain[0], &chain[1..], &name, &[], time)
        .map(|_| ())
}

#[test]
fn issues_once_and_covers_the_servers_names() {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new(dir.path().join("tls"));
    let now = OffsetDateTime::now_utc();
    let id = identity(&["192.168.2.20"]);
    assert_eq!(pki.ensure_current(&id, now).unwrap(), Renewal::Issued);
    assert_eq!(pki.ensure_current(&id, now).unwrap(), Renewal::Unchanged);

    let (chain, _) = pki.leaf_pem().unwrap();
    for name in [
        "tower.local",
        "tower.lan",
        "tower.home.arpa",
        "localhost",
        "192.168.2.20",
        "127.0.0.1",
    ] {
        verify(&pki, &chain, name, now).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    assert!(verify(&pki, &chain, "tower.example.com", now).is_err());
    // Only the server's own names: not other devices on the home network.
    assert!(verify(&pki, &chain, "tower", now).is_err());
    assert!(verify(&pki, &chain, "nas.local", now).is_err());
    assert!(verify(&pki, &chain, "192.168.2.21", now).is_err());

    use std::os::unix::fs::PermissionsExt;
    for (file, mode) in [("ca.key", 0o600), ("server.key", 0o600), ("ca.pem", 0o644)] {
        let meta = std::fs::metadata(dir.path().join("tls").join(file)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, mode, "{file}");
    }
    assert_eq!(pki.ca_fingerprint().unwrap().len(), 64);
}

#[test]
fn renews_before_expiry_and_on_address_change_keeping_the_ca() {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new(dir.path());
    let now = OffsetDateTime::now_utc();
    let id = identity(&["192.168.2.20"]);
    pki.ensure_current(&id, now).unwrap();
    let fingerprint = pki.ca_fingerprint().unwrap();

    let almost = now + Duration::days(LEAF_DAYS - RENEW_DAYS - 1);
    assert_eq!(pki.ensure_current(&id, almost).unwrap(), Renewal::Unchanged);
    let due = now + Duration::days(LEAF_DAYS - RENEW_DAYS + 1);
    assert_eq!(pki.ensure_current(&id, due).unwrap(), Renewal::Issued);

    let moved = identity(&["192.168.2.20", "10.0.0.5"]);
    assert_eq!(pki.ensure_current(&moved, due).unwrap(), Renewal::Issued);
    let (chain, _) = pki.leaf_pem().unwrap();
    verify(&pki, &chain, "10.0.0.5", due).unwrap();
    assert_eq!(
        pki.ca_fingerprint().unwrap(),
        fingerprint,
        "pinned devices keep trusting the server"
    );

    // A renamed server keeps the names and addresses its CA covers; the new
    // name is outside the CA's constraints.
    let renamed = Identity {
        hostname: "attic".into(),
        addresses: moved.addresses.clone(),
    };
    pki.ensure_current(&renamed, due).unwrap();
    let (chain, _) = pki.leaf_pem().unwrap();
    verify(&pki, &chain, "tower.local", due).unwrap();
    verify(&pki, &chain, "10.0.0.5", due).unwrap();
    assert!(verify(&pki, &chain, "attic.local", due).is_err());

    // Renamed on purpose: a new CA covers the new name only.
    pki.rename(&renamed, due).unwrap();
    let (chain, _) = pki.leaf_pem().unwrap();
    assert_ne!(pki.ca_fingerprint().unwrap(), fingerprint);
    verify(&pki, &chain, "attic.local", due).unwrap();
    verify(&pki, &chain, "10.0.0.5", due).unwrap();
    assert!(verify(&pki, &chain, "tower.local", due).is_err());
    assert_eq!(
        pki.ensure_current(&renamed, due).unwrap(),
        Renewal::Unchanged
    );
    pki.rename(&renamed, due).unwrap();
    assert!(
        verify(&pki, &chain, "attic.local", due).is_ok(),
        "renaming again to the same name changes nothing"
    );
}

/// Even someone holding the CA key cannot make a certificate a browser that
/// installed the CA would accept for another website or a public address.
#[test]
fn name_constraints_refuse_foreign_names() {
    use rcgen::{CertificateParams, Issuer, KeyPair, PKCS_ECDSA_P256_SHA256, SanType};

    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new(dir.path());
    let now = OffsetDateTime::now_utc();
    pki.ensure_current(&identity(&[]), now).unwrap();
    let ca_key =
        KeyPair::from_pem(&std::fs::read_to_string(dir.path().join("ca.key")).unwrap()).unwrap();
    let issuer = Issuer::from_ca_cert_pem(&pki.ca_pem().unwrap(), &ca_key).unwrap();

    for (name, san) in [
        (
            "bank.example",
            SanType::DnsName("bank.example".try_into().unwrap()),
        ),
        (
            "8.8.8.8",
            SanType::IpAddress("8.8.8.8".parse::<IpAddr>().unwrap()),
        ),
    ] {
        let mut params = CertificateParams::default();
        params.subject_alt_names = vec![san];
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(30);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let rogue = params.signed_by(&key, &issuer).unwrap();
        let chain = format!("{}{}", rogue.pem(), pki.ca_pem().unwrap());
        assert!(
            verify(&pki, chain.as_bytes(), name, now).is_err(),
            "{name} must be refused"
        );
    }
}

#[tokio::test]
async fn serves_https_pinned_to_the_ca() {
    use http_body_util::BodyExt;
    use hyper_util::rt::TokioIo;

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let pki = Arc::new(Pki::new(dir.path()));
    pki.ensure_current(&identity(&[]), OffsetDateTime::now_utc())
        .unwrap();
    let config = enzimos_server_api::serve::https_config(&pki, &identity(&[]))
        .unwrap()
        .browser;
    let state = AppState::for_tests(None).0.with_pki(pki.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(enzimos_server_api::serve::serve(
        listener,
        config,
        router(state),
        async {
            let _ = stopped.await;
        },
    ));

    let mut roots = RootCertStore::empty();
    roots
        .add(certs(pki.ca_pem().unwrap().as_bytes()).remove(0))
        .unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tls = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .unwrap();
    tokio::spawn(conn);
    let request = hyper::Request::get("/api/v1/tls")
        .header("host", "localhost")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let info: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["caFingerprint"], pki.ca_fingerprint().unwrap());
    assert!(
        info["caPem"]
            .as_str()
            .unwrap()
            .starts_with("-----BEGIN CERTIFICATE-----")
    );
    let _ = stop.send(());
}

#[test]
fn interrupted_rename_reuses_the_staged_generation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tls");
    let pki = Pki::new(&path);
    let now = OffsetDateTime::now_utc();
    let mut id = identity(&["10.0.0.5"]);
    pki.ensure_current(&id, now).unwrap();
    id.hostname = "attic".into();
    pki.stage_name(&id, now).unwrap();
    let staged = std::fs::read(path.join("rename-stage/ca.pem")).unwrap();
    std::fs::remove_file(path.join("ca.pem")).unwrap();
    let reopened = Pki::new(&path);
    assert_eq!(reopened.pending_name().unwrap().as_deref(), Some("attic"));
    reopened.rename(&id, now).unwrap();
    assert_eq!(reopened.ca_pem().unwrap().as_bytes(), staged);
    assert!(reopened.pending_name().unwrap().is_none());
    verify(
        &reopened,
        &reopened.leaf_pem().unwrap().0,
        "attic.local",
        now,
    )
    .unwrap();
}
