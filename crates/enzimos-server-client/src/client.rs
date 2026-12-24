//! HTTPS to one server: unverified only to read the server's certificate
//! authority before pairing, then always pinned to that authority, with the
//! device certificate once paired.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use enzimos_server_protocol::{LINK_VERSION, LINK_VERSION_HEADER};

use crate::Error;

const CONNECT: Duration = Duration::from_secs(10);
/// One address's share of [`CONNECT`], so an unreachable address leaves
/// time for the next.
const ATTEMPT: Duration = Duration::from_secs(4);
const REQUEST: Duration = Duration::from_secs(60);

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// The SHA-256 of the first certificate in `pem`, lowercase hex.
pub fn fingerprint(pem: &str) -> Result<String, Error> {
    let cert = CertificateDer::pem_slice_iter(pem.as_bytes())
        .next()
        .ok_or_else(|| Error::Protocol("no certificate".into()))?
        .map_err(|e| Error::Protocol(format!("certificate: {e}")))?;
    Ok(Sha256::digest(cert.as_ref())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Accepts any certificate. Used once, to read the CA a server offers before
/// pairing; nothing secret is sent over it, and the pairing handshake is
/// bound to that CA, so a substituted one makes pairing fail.
#[derive(Debug)]
struct AcceptAny;

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A device's certificate and key in PEM.
#[derive(Clone)]
pub struct Identity {
    pub certificate: String,
    pub key: String,
}

/// One server address with its TLS settings.
#[derive(Clone)]
pub struct Client {
    host: String,
    port: u16,
    config: Arc<ClientConfig>,
    private_name: bool,
}

fn public_dns(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.contains('.')
        && host.parse::<std::net::IpAddr>().is_err()
        && ![".local", ".lan", ".home.arpa", ".internal"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
}

impl Client {
    /// A public address must authenticate the initial CA download before
    /// password pairing. Never downgrade a failed public handshake.
    pub(crate) fn discovery(host: &str, port: u16) -> Self {
        if !public_dns(host) {
            return Self::unverified(host, port);
        }
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("default protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            host: host.to_owned(),
            port,
            config: Arc::new(config),
            private_name: false,
        }
    }

    /// Unverified, for reading the CA before pairing only.
    pub fn unverified(host: &str, port: u16) -> Self {
        let config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("default protocol versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny))
            .with_no_client_auth();
        Self {
            host: host.to_owned(),
            port,
            config: Arc::new(config),
            private_name: false,
        }
    }

    /// Pinned to `ca_pem`, optionally presenting a device identity.
    pub fn pinned(
        host: &str,
        port: u16,
        ca_pem: &str,
        identity: Option<&Identity>,
    ) -> Result<Self, Error> {
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            roots
                .add(cert.map_err(|e| Error::Protocol(format!("CA: {e}")))?)
                .map_err(|e| Error::Protocol(format!("CA: {e}")))?;
        }
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
            .build()
            .map_err(|e| Error::Protocol(format!("CA: {e}")))?;
        let builder = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("default protocol versions")
            .with_webpki_verifier(verifier);
        let config = match identity {
            Some(identity) => {
                let certs = CertificateDer::pem_slice_iter(identity.certificate.as_bytes())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| Error::Protocol(format!("device certificate: {e}")))?;
                let key = PrivateKeyDer::from_pem_slice(identity.key.as_bytes())
                    .map_err(|e| Error::Protocol(format!("device key: {e}")))?;
                builder
                    .with_client_auth_cert(certs, key)
                    .map_err(|e| Error::Protocol(format!("device identity: {e}")))?
            }
            None => builder.with_no_client_auth(),
        };
        Ok(Self {
            host: host.to_owned(),
            port,
            // A public DNS name routes TCP but cannot be certified by the
            // constrained machine CA. Authenticate its existing localhost
            // SAN against the PAKE-bound per-server root, never public roots.
            private_name: public_dns(host) && crate::trust::check(ca_pem).is_ok(),
            config: Arc::new(config),
        })
    }

    /// A new TLS connection to the server.
    pub async fn connect(
        &self,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Error> {
        let tcp = self.tcp().await?;
        let name = ServerName::try_from(if self.private_name {
            "localhost".to_owned()
        } else {
            self.host.clone()
        })
        .map_err(|_| Error::Protocol(format!("bad host name {}", self.host)))?;
        let tls = tokio::time::timeout(
            CONNECT,
            tokio_rustls::TlsConnector::from(self.config.clone()).connect(name, tcp),
        )
        .await
        .map_err(|_| Error::Unreachable("TLS timed out".into()))?
        .map_err(|e| Error::Tls(e.to_string()))?;
        Ok(tls)
    }

    /// A TCP connection to the first of the server's addresses that answers.
    async fn tcp(&self) -> Result<tokio::net::TcpStream, Error> {
        let addresses = crate::resolve::addresses(&self.host, self.port).await;
        if addresses.is_empty() {
            return Err(Error::Unreachable(format!("{} was not found", self.host)));
        }
        let deadline = tokio::time::Instant::now() + CONNECT;
        let mut failed = Vec::new();
        for address in addresses {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            match tokio::time::timeout(left.min(ATTEMPT), tokio::net::TcpStream::connect(address))
                .await
            {
                Ok(Ok(tcp)) => {
                    let _ = tcp.set_nodelay(true);
                    return Ok(tcp);
                }
                Ok(Err(e)) => failed.push(format!("{address}: {e}")),
                Err(_) => failed.push(format!("{address}: timed out")),
            }
        }
        Err(Error::Unreachable(failed.join("; ")))
    }

    /// The `host` header value for requests to this server.
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 443 {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// Sends one request on a fresh connection and returns the response.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<hyper::Response<Incoming>, Error> {
        self.open().await?.send(method, path, body).await
    }

    /// A connection that carries one request after another.
    pub async fn open(&self) -> Result<Line, Error> {
        let tls = self.connect().await?;
        let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|e| Error::Unreachable(e.to_string()))?;
        tokio::spawn(connection);
        Ok(Line {
            host: self.authority(),
            sender,
        })
    }

    /// A JSON request; an error status becomes [`Error::Refused`].
    pub async fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> Result<T, Error> {
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let response = self.send(method, path, body).await?;
        let status = response.status();
        let bytes = tokio::time::timeout(REQUEST, response.into_body().collect())
            .await
            .map_err(|_| Error::Unreachable("no answer".into()))?
            .map_err(|e| Error::Unreachable(e.to_string()))?
            .to_bytes();
        if !status.is_success() {
            let error: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            return Err(Error::Refused {
                status: status.as_u16(),
                code: error["code"].as_str().unwrap_or("refused").to_owned(),
            });
        }
        let bytes = if bytes.is_empty() {
            Bytes::from_static(b"null")
        } else {
            bytes
        };
        serde_json::from_slice(&bytes).map_err(|e| Error::Protocol(e.to_string()))
    }
}

/// An open connection to the server. Read each answer to its end before the
/// next request.
pub struct Line {
    host: String,
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
}

impl Line {
    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<hyper::Response<Incoming>, Error> {
        let mut request = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", &self.host)
            .header(LINK_VERSION_HEADER, LINK_VERSION);
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let answer = async {
            self.sender.ready().await?;
            self.sender.send_request(request).await
        };
        tokio::time::timeout(REQUEST, answer)
            .await
            .map_err(|_| Error::Unreachable("no answer".into()))?
            .map_err(|e| Error::Unreachable(e.to_string()))
    }
}
