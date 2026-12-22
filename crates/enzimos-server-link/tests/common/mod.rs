//! A real HTTPS server for Server Link's tests, with an administrator signed in.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::Arc;

use enzimos_server_api::system::FixedSystem;
use enzimos_server_api::tls::{Identity, Pki};
use enzimos_server_api::{AppState, router};
use enzimos_server_link::{Client, Paired};
use enzimos_server_protocol::DeviceList;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub struct Server {
    pub addr: SocketAddr,
    pub pki: Arc<Pki>,
    pub dir: tempfile::TempDir,
    cookie: String,
    csrf: String,
    pub system: Arc<FixedSystem>,
    pub state: AppState,
    pub certificates: Arc<enzimos_server_api::serve::Certificates>,
}

impl Server {
    pub async fn start() -> Self {
        Self::start_with_ai(None).await
    }

    /// A server called `name`, which linked servers reach at its own port.
    pub async fn start_named(name: &str) -> Self {
        Self::start_inner(None, Some(name)).await
    }

    /// A server whose AI requests go to the inference socket `ai`.
    pub async fn start_with_ai(ai: Option<std::path::PathBuf>) -> Self {
        Self::start_inner(ai, None).await
    }

    async fn start_inner(ai: Option<std::path::PathBuf>, name: Option<&str>) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let pki = Arc::new(Pki::new(dir.path().join("tls")));
        let identity = Identity {
            hostname: "tower".into(),
            addresses: vec![],
        };
        pki.ensure_current(&identity, time::OffsetDateTime::now_utc())
            .unwrap();
        let https = enzimos_server_api::serve::https_config(&pki, &identity).unwrap();
        let system = Arc::new(FixedSystem::default());
        system.set("vpn-forget-device", json!({"removed":1}));
        system.set(
            "storage",
            json!({"shares": [
                {"name": "photos", "path": "/p", "source": "tank/photos", "readOnly": false,
                 "effective": [{"user": "anna", "level": "write"}]},
                {"name": "media", "path": "/m", "source": "tank/media", "readOnly": false,
                 "effective": [{"user": "anna", "level": "read"}, {"user": "ben", "level": "write"}]},
                {"name": "ben", "path": "/b", "source": "tank/ben", "readOnly": false,
                 "effective": [{"user": "ben", "level": "write"}]}
            ]}),
        );
        let backups = dir.path().join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join(enzimos_server_api::restic::MARKER), "").unwrap();
        let state = AppState::for_tests(None)
            .0
            .with_pki(pki.clone())
            .with_system(system.clone())
            .with_backups(backups);
        let state = match ai {
            Some(socket) => state.with_ai(socket),
            None => state,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = match name {
            Some(name) => state.with_identity(name, "localhost", addr.port()),
            None => state,
        };
        let devices = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = state.with_device_port(devices.local_addr().unwrap().port());
        tokio::spawn(enzimos_server_api::serve::serve(
            devices,
            https.device,
            router(state.clone()),
            std::future::pending(),
        ));
        let certificates = https.certificates.clone();
        let served = state.clone();
        tokio::spawn(enzimos_server_api::serve::serve(
            listener,
            https.browser,
            router(state),
            std::future::pending(),
        ));
        let mut server = Self {
            addr,
            pki,
            dir,
            cookie: String::new(),
            csrf: String::new(),
            system,
            state: served,
            certificates,
        };
        server.set_up().await;
        server
    }

    pub fn client(&self) -> Client {
        Client::pinned(
            "localhost",
            self.addr.port(),
            &self.pki.ca_pem().unwrap(),
            None,
        )
        .unwrap()
    }

    /// Creates the administrator `anna` and keeps her session.
    async fn set_up(&mut self) {
        let response = self
            .client()
            .send(
                "POST",
                "/api/v1/setup",
                Some(
                    serde_json::to_vec(&json!({"setupToken": "test-setup-code", "name": "anna", "password": "correct horse battery"}))
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        self.cookie = cookie.split(';').next().unwrap().to_owned();
        let session = self.admin("GET", "/api/v1/session", None).await;
        self.csrf = session["csrfToken"].as_str().unwrap().to_owned();
    }

    /// A request in anna's browser session.
    pub async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, bytes) = self.admin_raw(method, path, body).await;
        assert!(
            status < 300,
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    }

    pub async fn admin_raw(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Vec<u8>) {
        use http_body_util::BodyExt;
        let tcp = tokio::net::TcpStream::connect(self.addr).await.unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(
                rustls::pki_types::pem::PemObject::from_pem_slice(
                    self.pki.ca_pem().unwrap().as_bytes(),
                )
                .unwrap(),
            )
            .unwrap();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect("localhost".try_into().unwrap(), tcp)
            .await
            .unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls))
                .await
                .unwrap();
        tokio::spawn(conn);
        let request = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", format!("localhost:{}", self.addr.port()))
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .header("content-type", "application/json")
            .body(http_body_util::Full::new(bytes::Bytes::from(
                body.map(|b| b.to_string()).unwrap_or_default(),
            )))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        let status = response.status().as_u16();
        (
            status,
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
    }

    pub async fn pending_code(&self) -> (String, String) {
        let list: DeviceList =
            serde_json::from_value(self.admin("GET", "/api/v1/devices", None).await).unwrap();
        let p = list.pending.first().expect("a code is showing");
        (p.id.clone(), p.code.clone())
    }

    pub async fn devices(&self) -> DeviceList {
        serde_json::from_value(self.admin("GET", "/api/v1/devices", None).await).unwrap()
    }
}

/// Runs `enzimos-server-link pair` in its own process, typing the password
/// and then `code` (or the code the server shows).
pub async fn pair_command(
    server: &Server,
    file: &std::path::Path,
    code: Option<&str>,
    features: &[&str],
) -> (bool, String) {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_enzimos-server-link"))
        .arg("pair")
        .arg(format!("localhost:{}", server.addr.port()))
        .arg("anna")
        .arg("anna-laptop")
        .arg(file)
        .args(features)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"correct horse battery\n").await.unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = stdout.next_line().await.unwrap().unwrap_or_default();
    assert!(line.starts_with("code shown"), "{line}");
    let shown = server.pending_code().await.1;
    let typed = code.map_or(shown, str::to_owned);
    stdin
        .write_all(format!("{typed}\n").as_bytes())
        .await
        .unwrap();
    drop(stdin);
    let output = child.wait_with_output().await.unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

pub fn read_paired(file: &std::path::Path) -> Paired {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}
