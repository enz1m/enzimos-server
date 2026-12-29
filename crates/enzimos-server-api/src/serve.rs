//! The HTTPS listeners. Both serve the same routes with the certificate chosen by the name the
//! client asks for. The browser port never asks for a client certificate; the device port
//! requires one from the device authority, which each request then carries as
//! [`PeerCertificate`]. Asking browsers for an optional certificate would make some of them
//! prompt, or fail the page load.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert, WebPkiClientVerifier};
use rustls::sign::CertifiedKey;
use rustls::{RootCertStore, ServerConfig};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

use crate::error::{Error, Result};

/// A TLS handshake must finish within this time.
const HANDSHAKE: Duration = Duration::from_secs(15);

/// The SHA-256 of the client certificate the connection presented, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerCertificate(pub Option<[u8; 32]>);

/// The name the client asked for in TLS (SNI), lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerName(pub Option<String>);

#[derive(Clone, Copy)]
pub(crate) struct LocalAddress(pub std::net::IpAddr);

pub(crate) fn provider() -> Arc<CryptoProvider> {
    CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}

/// Loads a certificate chain and key in PEM.
pub fn certified_key(chain: &[u8], key: &[u8]) -> Result<CertifiedKey> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(chain)
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| Error::internal(format_args!("certificate chain: {e}")))?;
    let key = PrivateKeyDer::from_pem_slice(key)
        .map_err(|e| Error::internal(format_args!("certificate key: {e}")))?;
    let signing = provider()
        .key_provider
        .load_private_key(key)
        .map_err(|e| Error::internal(format_args!("certificate key: {e}")))?;
    Ok(CertifiedKey::new(certs, signing))
}

/// The server's certificate as clients see it: one with its names and
/// addresses, and one with its names only.
#[derive(Clone)]
pub struct ServerKeys {
    full: Arc<CertifiedKey>,
    // Some TLS libraries refuse the authority's address limits as soon as a
    // certificate has an address in it.
    named: Arc<CertifiedKey>,
}

impl ServerKeys {
    pub fn load(pki: &crate::tls::Pki) -> Result<Self> {
        let (chain, key) = pki.leaf_pem()?;
        let full = certified_key(&chain, &key)?;
        let (names, _) = key_names(&full);
        let now = time::OffsetDateTime::now_utc();
        let (chain, key) = pki.issue(&pki.ca_pem()?, &names, vec![], now)?;
        Ok(Self {
            full: Arc::new(full),
            named: Arc::new(certified_key(&chain, &key)?),
        })
    }
}

impl From<CertifiedKey> for ServerKeys {
    fn from(key: CertifiedKey) -> Self {
        let full = Arc::new(key);
        Self {
            named: full.clone(),
            full,
        }
    }
}

fn key_names(key: &CertifiedKey) -> (Vec<String>, Vec<std::net::IpAddr>) {
    key.cert
        .first()
        .and_then(|der| x509_parser::parse_x509_certificate(der.as_ref()).ok())
        .map(|(_, cert)| crate::tls::leaf_names(&cert))
        .unwrap_or_default()
}

// Update the private dashboard identities with the key, independently of
// app discovery. Only exact leaf names count, never CA suffixes.
#[derive(Debug)]
struct Dashboard {
    full: Arc<CertifiedKey>,
    named: Arc<CertifiedKey>,
    hosts: std::collections::HashSet<String>,
}

impl Dashboard {
    fn new(keys: ServerKeys) -> Self {
        let (names, ips) = key_names(&keys.full);
        let hosts = names
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .chain(ips.into_iter().map(|ip| ip.to_string()))
            .collect();
        Self {
            full: keys.full,
            named: keys.named,
            hosts,
        }
    }
}

/// Picks the certificate by the requested name: an app's own name gets its
/// certificate, everything else the server's.
#[derive(Debug)]
pub struct Certificates {
    server: RwLock<Dashboard>,
    previous: RwLock<HashMap<String, (i64, Arc<CertifiedKey>)>>,
    pub(crate) public: RwLock<Option<crate::trusted::Public>>,
    pub(crate) apps: RwLock<crate::trusted::AppRoutes>,
    names: RwLock<HashMap<String, Arc<CertifiedKey>>>,
}

impl Certificates {
    pub fn new(server: impl Into<ServerKeys>) -> Self {
        Self {
            previous: Default::default(),
            server: RwLock::new(Dashboard::new(server.into())),
            apps: RwLock::default(),
            names: RwLock::default(),
            public: RwLock::default(),
        }
    }

    pub fn set_server(&self, keys: ServerKeys) {
        *self.server.write().expect("certificate lock") = Dashboard::new(keys);
    }

    pub fn renew_aliases(
        &self,
        pki: &crate::tls::Pki,
        identity: &crate::tls::Identity,
    ) -> Result<()> {
        let now = time::OffsetDateTime::now_utc();
        let mut keys = HashMap::new();
        let mut issue = |host: String, ca: &str, addresses, at| -> Result<()> {
            let until = at + 90 * 86400;
            if until > now.unix_timestamp() {
                let (chain, key) = pki.issue(ca, std::slice::from_ref(&host), addresses, now)?;
                keys.insert(host, (until, Arc::new(certified_key(&chain, &key)?)));
            }
            Ok(())
        };
        let history = pki.history();
        if let Some(last) = history.first() {
            issue(
                "localhost".into(),
                &pki.ca_pem()?,
                identity.all_addresses(),
                last.at,
            )?;
        }
        for alias in history {
            let Some(label) = alias.host.strip_suffix(".local") else {
                continue;
            };
            let names = crate::tls::Pki::permitted(&alias.ca).unwrap_or_default();
            for suffix in ["local", "lan", "home.arpa", "internal"] {
                let host = format!("{label}.{suffix}");
                if !(alias.collided && host == alias.host)
                    && names.contains(&host)
                    && issue(host, &alias.ca, vec![], alias.at).is_err()
                {
                    crate::tls::warn_history();
                }
            }
        }
        *self.previous.write().expect("certificate lock") = keys;
        Ok(())
    }

    pub(crate) fn alias(&self, name: &str) -> Option<Arc<CertifiedKey>> {
        let keys = self.previous.read().expect("certificate lock");
        let (until, key) = keys.get(name)?;
        (*until > time::OffsetDateTime::now_utc().unix_timestamp()).then(|| key.clone())
    }

    pub(crate) fn dashboard_host(&self, host: &str) -> bool {
        self.server
            .read()
            .expect("certificate lock")
            .hosts
            .contains(host)
            || crate::trusted::dashboard_host(self, host)
    }

    /// Replaces the certificates for named hosts.
    pub fn set_names(&self, names: HashMap<String, Arc<CertifiedKey>>) {
        *self.names.write().expect("certificate lock") = names;
    }

    pub fn has_name(&self, name: &str) -> bool {
        self.names
            .read()
            .expect("certificate lock")
            .contains_key(name)
    }
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if let Some(name) = hello.server_name()
            && let Some(key) = self
                .names
                .read()
                .expect("certificate lock")
                .get(&name.to_ascii_lowercase())
        {
            return Some(key.clone());
        }
        let server = self.server.read().expect("certificate lock");
        // Clients that connect to an address send no name.
        Some(match hello.server_name() {
            Some(_) => server.named.clone(),
            None => server.full.clone(),
        })
    }
}

// Public certificates never change the private CA or the mTLS listener.
#[derive(Debug)]
struct Browser(Arc<Certificates>);
impl ResolvesServerCert for Browser {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if let Some(name) = hello.server_name()
            && !self.0.has_name(&name.to_ascii_lowercase())
            && let Some(public) = self.0.public.read().expect("certificate lock").as_ref()
            && let Some(key) = public.browser_key(&self.0, name)
        {
            return Some(key);
        }
        self.0.resolve(hello)
    }
}

/// The browser port's TLS configuration: certificates by name, no client certificates.
pub fn browser_config(certificates: Arc<Certificates>) -> Result<ServerConfig> {
    let mut config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::internal(format_args!("TLS: {e}")))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Browser(certificates)));
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

#[derive(Debug)]
struct Device(Arc<Certificates>);
impl ResolvesServerCert for Device {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let name = hello
            .server_name()
            .unwrap_or("localhost")
            .to_ascii_lowercase();
        self.0.alias(&name).or_else(|| self.0.resolve(hello))
    }
}

/// The device port's TLS configuration: the same certificates, and a client
/// certificate signed by the device authority in `device_ca` is required.
pub fn device_config(certificates: Arc<Certificates>, device_ca: Vec<u8>) -> Result<ServerConfig> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(device_ca))
        .map_err(|e| Error::internal(format_args!("device authority: {e}")))?;
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .map_err(|e| Error::internal(format_args!("device verifier: {e}")))?;
    let mut config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::internal(format_args!("TLS: {e}")))?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(Arc::new(Device(certificates)));
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

/// Both TLS configurations.
pub struct Https {
    pub certificates: Arc<Certificates>,
    pub browser: Arc<ServerConfig>,
    pub device: Arc<ServerConfig>,
}

/// Serves `app` over TLS on `listener` until `shutdown` completes, then lets
/// open connections finish for up to ten seconds.
pub async fn serve(
    listener: TcpListener,
    config: Arc<ServerConfig>,
    app: Router,
    shutdown: impl Future<Output = ()>,
) {
    let acceptor = TlsAcceptor::from(config);
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        let (tcp, addr) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    tracing::warn!(%e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let app = app.clone();
        let watcher = graceful.watcher();
        tokio::spawn(async move {
            let local = tcp
                .local_addr()
                .ok()
                .map(|a| LocalAddress(a.ip().to_canonical()));
            let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE, acceptor.accept(tcp)).await else {
                return;
            };
            let (_, session) = tls.get_ref();
            let peer = PeerCertificate(
                session
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .map(|cert| Sha256::digest(cert.as_ref()).into()),
            );
            let name = ServerName(session.server_name().map(str::to_ascii_lowercase));
            let service = hyper::service::service_fn(
                move |mut req: hyper::Request<hyper::body::Incoming>| {
                    req.extensions_mut().insert(ConnectInfo(addr));
                    if let Some(local) = local {
                        req.extensions_mut().insert(local);
                    }
                    req.extensions_mut().insert(peer);
                    req.extensions_mut().insert(name.clone());
                    app.clone().oneshot(req.map(axum::body::Body::new))
                },
            );
            let builder = Builder::new(TokioExecutor::new());
            let connection = builder.serve_connection_with_upgrades(TokioIo::new(tls), service);
            let _ = watcher.watch(connection.into_owned()).await;
        });
    }
    drop(listener);
    tokio::select! {
        () = graceful.shutdown() => {}
        () = tokio::time::sleep(Duration::from_secs(10)) => {}
    }
}

/// The certificates and TLS configurations for `pki`: the server's current
/// certificate, and the device authority, created if missing.
pub fn https_config(pki: &crate::tls::Pki, identity: &crate::tls::Identity) -> Result<Https> {
    pki.ensure_device_ca(identity, time::OffsetDateTime::now_utc())?;
    let certificates = Arc::new(Certificates::new(ServerKeys::load(pki)?));
    certificates.renew_aliases(pki, identity)?;
    Ok(Https {
        browser: Arc::new(browser_config(certificates.clone())?),
        device: Arc::new(device_config(certificates.clone(), pki.device_ca_der()?)?),
        certificates,
    })
}

#[cfg(test)]
#[test]
fn old_pins_verify_only_their_own_names_after_repeated_renames() {
    use crate::tls::{Identity, Pki};
    use rustls::client::{WebPkiServerVerifier, danger::ServerCertVerifier};
    use rustls::pki_types::{ServerName, UnixTime};
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new(dir.path());
    let now = time::OffsetDateTime::now_utc();
    let mut id = Identity {
        hostname: "demo1".into(),
        addresses: vec![],
    };
    pki.ensure_current(&id, now).unwrap();
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(pki.ca_pem().unwrap().as_bytes()).unwrap())
        .unwrap();
    let pin = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .unwrap();
    for label in ["demo2", "demo3"] {
        id.hostname = label.into();
        pki.rename(&id, now).unwrap();
    }
    let history = pki.history();
    let mut wrong = history[0].clone();
    wrong.host = "demo3.local".into();
    let mut mismatch = wrong.clone();
    mismatch.host = "demo4.local".into();
    let mixed = serde_json::json!([null, wrong, mismatch, history[0], history[0], history[1]]);
    std::fs::write(dir.path().join("rename-history.json"), mixed.to_string()).unwrap();
    assert_eq!(pki.history(), history);
    let keys = https_config(&Pki::new(dir.path()), &id)
        .unwrap()
        .certificates;
    let check = |host: &'static str, leaf: &CertifiedKey| {
        pin.verify_server_cert(
            &leaf.cert[0],
            &leaf.cert[1..],
            &ServerName::try_from(host).unwrap(),
            &[],
            UnixTime::now(),
        )
    };
    for host in [
        "demo1.local",
        "demo1.lan",
        "demo1.home.arpa",
        "demo1.internal",
    ] {
        check(host, &keys.alias(host).unwrap()).unwrap();
    }
    check("127.0.0.1", &keys.alias("localhost").unwrap()).unwrap();
    check("localhost", &keys.alias("localhost").unwrap()).unwrap();
    assert!(check("demo2.local", &keys.alias("demo2.local").unwrap()).is_err());
    assert!(keys.alias("demo3.local").is_none());
}
