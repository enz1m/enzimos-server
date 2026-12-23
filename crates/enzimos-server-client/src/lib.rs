//! A paired client of an enzimOS Server: the pairing, HTTPS pinned to the
//! server's certificate authority, and the pairing's own record.
//!
//! The desktop's Server Link and servers that link to each other use it.

pub mod client;
mod resolve;
pub mod trust;

use data_encoding::BASE64;
use enzimos_pairing::DeviceStart;
use enzimos_server_protocol::{
    DeviceFeature, DeviceInfo, DeviceSharesResponse, PAIRING_CONTEXT, PairingAnswer,
    PairingExchange, PairingFinish, PairingResult, PairingStart, PairingStarted, ShareProtection,
    TlsInfo,
};
use serde::{Deserialize, Serialize};

pub use client::{Client, Identity};

/// The HTTPS port servers listen on.
pub const PORT: u16 = 443;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The server could not be reached.
    Unreachable(String),
    /// TLS failed, for example a certificate that does not match the pinned CA.
    Tls(String),
    /// The server answered with an error status and code.
    Refused { status: u16, code: String },
    /// The codes did not match: wrong code, or not the server we think.
    CodeMismatch,
    /// The answer was not understood.
    Protocol(String),
    /// The server's link version is older than this program supports.
    ServerTooOld,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unreachable(e) => write!(f, "server not reachable: {e}"),
            Error::Tls(e) => write!(f, "secure connection failed: {e}"),
            Error::Refused { status, code } => write!(f, "refused ({status} {code})"),
            Error::CodeMismatch => f.write_str("the codes did not match"),
            Error::Protocol(e) => write!(f, "unexpected answer: {e}"),
            Error::ServerTooOld => f.write_str("the server needs an update first"),
        }
    }
}

impl std::error::Error for Error {}

/// The code a server refuses a client with whose link version is too old.
pub const CLIENT_TOO_OLD: &str = "client-too-old";
/// The oldest link version of a server this program works with.
const OLDEST_SERVER: u64 = 1;

/// Reads an answer that states the server's link version. The version comes
/// first: an unsupported server's answer may not be readable otherwise.
fn versioned<T: serde::de::DeserializeOwned>(answer: serde_json::Value) -> Result<T, Error> {
    // A server from before versions has the first one.
    if answer["linkVersion"].as_u64().unwrap_or(1) < OLDEST_SERVER {
        return Err(Error::ServerTooOld);
    }
    serde_json::from_value(answer).map_err(|e| Error::Protocol(e.to_string()))
}

/// Everything a paired server needs, kept by the desktop. The key and the
/// share password are secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Paired {
    pub host: String,
    /// The dashboard's port, for opening it in a browser.
    pub port: u16,
    /// The port that takes this device's certificate.
    pub device_port: u16,
    pub ca_pem: String,
    pub certificate: String,
    pub key: String,
    pub info: DeviceInfo,
    #[serde(default)]
    pub vpn_keys: Option<(String, String)>,
}

impl Paired {
    pub fn identity(&self) -> Identity {
        Identity {
            certificate: self.certificate.clone(),
            key: self.key.clone(),
        }
    }

    /// A client pinned to the server with this device's certificate.
    pub fn client(&self) -> Result<Client, Error> {
        Client::pinned(
            &self.host,
            self.device_port,
            &self.ca_pem,
            Some(&self.identity()),
        )
    }

    /// The device's current information and credentials.
    pub async fn refresh(&mut self) -> Result<(), Error> {
        let info = self
            .client()?
            .json("GET", "/api/v1/device", None::<&()>)
            .await?;
        self.info = versioned(info)?;
        Ok(())
    }

    /// Fails with [`Error::ServerTooOld`] when the server needs an update.
    pub async fn check_version(&self) -> Result<(), Error> {
        let tls = self
            .client()?
            .json("GET", "/api/v1/tls", None::<&()>)
            .await?;
        versioned::<serde_json::Value>(tls).map(|_| ())
    }

    /// Per-share protection and pool status metadata. Returns `Ok(None)` when
    /// talking to an older server that does not expose `/api/v1/device/shares`.
    pub async fn shares(&self) -> Result<Option<Vec<ShareProtection>>, Error> {
        if !self.info.device.features.contains(&DeviceFeature::Files) {
            return Ok(Some(Vec::new()));
        }
        match self
            .client()?
            .json::<DeviceSharesResponse>("GET", "/api/v1/device/shares", None::<&()>)
            .await
        {
            Ok(reply) => Ok(Some(reply.shares)),
            Err(Error::Refused { status: 404, .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// The restic repository URL of `repository`, by default this device's own.
    pub fn restic_repository(&self, repository: Option<&str>) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!(
            "rest:https://{host}:{}/api/v1/device/backups/{}/",
            self.device_port,
            repository.unwrap_or(&self.info.device.id)
        )
    }

    /// Writes the server's CA and the device certificate with its key into
    /// `dir` (which must be private) for restic's `--cacert` and
    /// `--tls-client-cert`, and returns their paths.
    pub fn write_tls_files(
        &self,
        dir: &std::path::Path,
    ) -> std::io::Result<(std::path::PathBuf, std::path::PathBuf)> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let write = |name: &str, contents: &str| -> std::io::Result<std::path::PathBuf> {
            let path = dir.join(name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(contents.as_bytes())?;
            Ok(path)
        };
        let ca = write("server-ca.pem", &self.ca_pem)?;
        let client = write("device.pem", &format!("{}{}", self.certificate, self.key))?;
        Ok((ca, client))
    }

    /// Asks the server to forget this device.
    pub async fn unpair(&self) -> Result<(), Error> {
        self.client()?
            .json::<serde_json::Value>("DELETE", "/api/v1/device", None::<&()>)
            .await
            .map(|_| ())
    }
}

/// A pairing in progress: signed in, waiting for the code the server shows.
pub struct Pairing {
    host: String,
    port: u16,
    ca_pem: String,
    ca_fingerprint: String,
    pub pairing_id: String,
    pub expires_at: i64,
    /// The server's host name.
    pub server: String,
}

impl Pairing {
    /// The fingerprint of the server's CA, as the server presented it.
    pub fn ca_fingerprint(&self) -> &str {
        &self.ca_fingerprint
    }
}

/// Reads the server's CA, then signs in over a connection pinned to it. The
/// server then shows a code.
pub async fn start(
    host: &str,
    port: u16,
    name: &str,
    password: &str,
    totp_code: Option<&str>,
    device_name: &str,
) -> Result<Pairing, Error> {
    start_with(host, port, name, password, totp_code, device_name, None).await
}

/// A server link must verify the fingerprint displayed on the other console
/// before the first authenticated POST. Desktop pairing has its own flow.
pub async fn start_with(
    host: &str,
    port: u16,
    name: &str,
    password: &str,
    totp_code: Option<&str>,
    device_name: &str,
    server_pin: Option<&str>,
) -> Result<Pairing, Error> {
    let tls = Client::discovery(host, port)
        .json("GET", "/api/v1/tls", None::<&()>)
        .await?;
    let tls: TlsInfo = versioned(tls)?;
    let ca_fingerprint = client::fingerprint(&tls.ca_pem)?;
    if let Some(expected) = server_pin {
        let compact = normalize_fingerprint(expected);
        if !compact.eq_ignore_ascii_case(&ca_fingerprint) {
            return Err(Error::Tls(
                "Server fingerprint did not match the console".into(),
            ));
        }
    }
    let pinned = Client::pinned(host, port, &tls.ca_pem, None)?;
    let started: PairingStarted = pinned
        .json(
            "POST",
            "/api/v1/pairing",
            Some(&PairingStart {
                name: name.to_owned(),
                password: password.to_owned(),
                totp_code: totp_code.map(str::to_owned),
                device_name: device_name.to_owned(),
                server_link: server_pin.is_some(),
            }),
        )
        .await?;
    Ok(Pairing {
        host: host.to_owned(),
        port,
        ca_pem: tls.ca_pem,
        ca_fingerprint,
        pairing_id: started.pairing_id,
        expires_at: started.expires_at,
        server: started.server,
    })
}

/// Completes a pairing someone else started on the server, from its id and
/// code. Like [`start`] it reads the server's CA first, and a substituted CA
/// makes the handshake fail.
pub async fn finish_started(
    host: &str,
    port: u16,
    pairing_id: &str,
    expected_pin: &str,
    code: &str,
    features: &[DeviceFeature],
) -> Result<Paired, Error> {
    let tls = Client::unverified(host, port)
        .json("GET", "/api/v1/tls", None::<&()>)
        .await?;
    let tls: TlsInfo = versioned(tls)?;
    let ca_fingerprint = client::fingerprint(&tls.ca_pem)?;
    if !expected_pin.eq_ignore_ascii_case(&ca_fingerprint) {
        return Err(Error::Tls("Reverse server identity changed".into()));
    }
    let pairing = Pairing {
        host: host.to_owned(),
        port,
        ca_pem: tls.ca_pem,
        ca_fingerprint,
        pairing_id: pairing_id.to_owned(),
        expires_at: 0,
        server: String::new(),
    };
    finish(pairing, code, features).await
}

/// Runs the handshake with the code the person typed, then sends a
/// certificate request for a new device key.
pub async fn finish(
    pairing: Pairing,
    code: &str,
    features: &[DeviceFeature],
) -> Result<Paired, Error> {
    let start = DeviceStart::new(
        PAIRING_CONTEXT,
        code,
        &pairing.pairing_id,
        &pairing.ca_fingerprint,
    )
    .map_err(|_| Error::CodeMismatch)?;
    let client = Client::pinned(&pairing.host, pairing.port, &pairing.ca_pem, None)?;
    let path = format!("/api/v1/pairing/{}", pairing.pairing_id);
    let answer: PairingAnswer = client
        .json(
            "POST",
            &format!("{path}/exchange"),
            Some(&PairingExchange {
                message: BASE64.encode(start.message()),
            }),
        )
        .await?;
    let decode = |v: &str| {
        BASE64
            .decode(v.as_bytes())
            .map_err(|_| Error::Protocol("not base64".into()))
    };
    let keys = start
        .finish(&decode(&answer.message)?, &decode(&answer.tag)?)
        .map_err(|_| Error::CodeMismatch)?;
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
        .map_err(|e| Error::Protocol(format!("device key: {e}")))?;
    let request = rcgen::CertificateParams::default()
        .serialize_request(&key)
        .and_then(|r| r.pem())
        .map_err(|e| Error::Protocol(format!("certificate request: {e}")))?;
    let tag = keys.confirm(request.as_bytes());
    let result: PairingResult = client
        .json(
            "POST",
            &format!("{path}/finish"),
            Some(&PairingFinish {
                request,
                tag: BASE64.encode(&tag),
                features: features.to_vec(),
            }),
        )
        .await
        .map_err(|e| match e {
            Error::Refused { code, .. } if code == "code-mismatch" => Error::CodeMismatch,
            other => other,
        })?;
    if client::fingerprint(&result.ca_pem)? != pairing.ca_fingerprint {
        return Err(Error::Protocol(
            "the server changed its certificate authority".into(),
        ));
    }
    Ok(Paired {
        host: pairing.host,
        port: pairing.port,
        device_port: result.device_port,
        ca_pem: pairing.ca_pem,
        certificate: result.certificate,
        key: key.serialize_pem(),
        info: result.info,
        vpn_keys: None,
    })
}

fn normalize_fingerprint(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != ':')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_too_old_server_is_named_even_when_its_answer_is_not_understood() {
        let old = versioned::<TlsInfo>(json!({"linkVersion": OLDEST_SERVER - 1, "ca": 1}));
        assert_eq!(old, Err(Error::ServerTooOld));
        let unversioned = versioned::<TlsInfo>(json!({"ca": 1}));
        assert!(matches!(unversioned, Err(Error::Protocol(_))));
    }
}
