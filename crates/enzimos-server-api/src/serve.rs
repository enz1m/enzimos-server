//! The HTTPS listeners. Both serve the same routes with the certificate
//! chosen by the name the client asks for. The browser port never asks for a
//! client certificate; the device port requires one from the device
//! authority, which each request then carries as [`PeerCertificate`]. Asking
//! browsers for an optional certificate would make some of them prompt, or
//! fail the page load.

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

// Update the private dashboard identities with the key, independently of
// app discovery. Only exact leaf names count, never CA suffixes.
#[derive(Debug)]
struct Dashboard {
    key: Arc<CertifiedKey>,
    hosts: std::collections::HashSet<String>,
}

impl Dashboard {
    fn new(key: CertifiedKey) -> Self {
        let (names, ips) = key
            .cert
            .first()
            .and_then(|der| x509_parser::parse_x509_certificate(der.as_ref()).ok())
            .map(|(_, cert)| crate::tls::leaf_names(&cert))
            .unwrap_or_default();
        let hosts = names
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .chain(ips.into_iter().map(|ip| ip.to_string()))
            .collect();
        Self {
            key: Arc::new(key),
            hosts,
        }
    }
}

/// Picks the certificate by the requested name: an app's own name gets its
/// certificate, everything else the server's.
#[derive(Debug)]
pub struct Certificates {
    server: RwLock<Dashboard>,
    pub(crate) public: RwLock<Option<crate::trusted::Public>>,
    pub(crate) apps: RwLock<crate::trusted::AppRoutes>,
    names: RwLock<HashMap<String, Arc<CertifiedKey>>>,
}

impl Certificates {
    pub fn new(server: CertifiedKey) -> Self {
        Self {
            server: RwLock::new(Dashboard::new(server)),
            apps: RwLock::default(),
            names: RwLock::default(),
            public: RwLock::default(),
        }
    }

    pub fn set_server(&self, key: CertifiedKey) {
        *self.server.write().expect("certificate lock") = Dashboard::new(key);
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
        Some(self.server.read().expect("certificate lock").key.clone())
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

/// The browser port's TLS configuration: certificates by name, no client
/// certificates.
pub fn browser_config(certificates: Arc<Certificates>) -> Result<ServerConfig> {
    let mut config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::internal(format_args!("TLS: {e}")))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Browser(certificates)));
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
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
        .with_cert_resolver(certificates);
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
    let (chain, key) = pki.leaf_pem()?;
    let certificates = Arc::new(Certificates::new(certified_key(&chain, &key)?));
    Ok(Https {
        browser: Arc::new(browser_config(certificates.clone())?),
        device: Arc::new(device_config(certificates.clone(), pki.device_ca_der()?)?),
        certificates,
    })
}
