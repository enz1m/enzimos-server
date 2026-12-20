//! Optional ACME identity for the dashboard. No public CA participates in
//! pairing or client authentication. The ACME process never owns a listener.
use crate::{
    AppState,
    auth::{Admin, Client, audit},
    error::{Error, Result},
    seal::Sealer,
    serve,
};
use axum::{
    Json, Router,
    extract::{Path as Param, State},
    http::StatusCode,
    routing::get,
};
use enzimos_server_protocol::NotificationLevel;
use rustls::{
    RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier},
    pki_types::{ServerName, UnixTime},
    sign::CertifiedKey,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{Mutex, Notify},
};

const DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";
const DAY: i64 = 86400;
fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Debug)]
pub(crate) struct Public {
    name: String,
    from: i64,
    until: i64,
    key: Arc<CertifiedKey>,
}
impl Public {
    pub(crate) fn select(&self, name: &str, at: i64) -> Option<Arc<CertifiedKey>> {
        (self.name.eq_ignore_ascii_case(name) && (self.from..self.until).contains(&at))
            .then(|| self.key.clone())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    domain: String,
    email: String,
    method: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    nameserver: String,
    #[serde(default)]
    key_name: String,
    accept_terms: bool,
}

fn dns_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
impl Config {
    fn valid(&self, http: bool) -> bool {
        let domain = &self.domain;
        dns_name(domain)
            && domain.contains('.')
            && domain == &domain.to_ascii_lowercase()
            && ![".local", ".lan", ".home.arpa", ".internal", ".localhost"]
                .iter()
                .any(|s| domain.ends_with(s))
            && domain
                .rsplit('.')
                .next()
                .is_some_and(|s| s.bytes().any(|b| b.is_ascii_alphabetic()))
            && self.accept_terms
            && self.email.len() <= 200
            && self.email.split_once('@').is_some_and(|(user, host)| {
                !user.is_empty()
                    && user
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
                    && dns_name(host)
                    && host.contains('.')
            })
            && self.secret.len() <= 1024
            && match self.method.as_str() {
                "http" => http && self.secret.is_empty(),
                "cloudflare" => {
                    !self.secret.is_empty() && self.secret.bytes().all(|b| b.is_ascii_graphic())
                }
                "rfc2136" => {
                    dns_name(self.key_name.strip_suffix('.').unwrap_or(&self.key_name))
                        && (self
                            .nameserver
                            .parse::<std::net::SocketAddr>()
                            .is_ok_and(|a| a.port() != 0)
                            || self.nameserver.rsplit_once(':').is_some_and(|(h, p)| {
                                dns_name(h) && p.parse::<u16>().is_ok_and(|n| n > 0)
                            }))
                        && data_encoding::BASE64
                            .decode(self.secret.as_bytes())
                            .is_ok_and(|s| !s.is_empty())
                }
                _ => false,
            }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Bundle {
    domain: String,
    chain: String,
    key: String,
}
impl Bundle {
    fn verify(&self, roots: Arc<RootCertStore>) -> Option<Public> {
        let key = serve::certified_key(self.chain.as_bytes(), self.key.as_bytes()).ok()?;
        key.keys_match().ok()?;
        let (leaf, rest) = key.cert.split_first()?;
        let name = ServerName::try_from(self.domain.as_str()).ok()?;
        WebPkiServerVerifier::builder_with_provider(roots, serve::provider())
            .build()
            .ok()?
            .verify_server_cert(leaf, rest, &name, &[], UnixTime::now())
            .ok()?;
        let (_, cert) = x509_parser::parse_x509_certificate(leaf.as_ref()).ok()?;
        Some(Public {
            name: self.domain.clone(),
            from: cert.validity().not_before.timestamp(),
            until: cert.validity().not_after.timestamp(),
            key: Arc::new(key),
        })
    }
}

// One encrypted, atomically replaced snapshot. Never serialize this type to
// the API. lego's own working files are not the published certificate.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Record {
    config: Option<Config>,
    active: Option<Bundle>,
    retry: i64,
    failed: bool,
    warned: u8,
}
pub(crate) struct Service {
    dir: PathBuf,
    http: bool,
    roots: Arc<RootCertStore>,
    work: Mutex<()>,
    wake: Notify,
    #[cfg(test)]
    pebble: Option<PathBuf>,
}

impl Service {
    fn new(dir: PathBuf, http: bool) -> Self {
        Self {
            dir,
            http,
            roots: Arc::new(RootCertStore::from_iter(
                webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
            )),
            work: Mutex::new(()),
            wake: Notify::new(),
            #[cfg(test)]
            pebble: None,
        }
    }

    fn load(&self, key: &Sealer) -> Result<Record> {
        let path = self.dir.join("dashboard.sealed");
        if !path.try_exists().map_err(Error::internal)? {
            return Ok(Record::default());
        }
        let bytes = fs::read(path).map_err(Error::internal)?;
        key.open_sealed(&bytes)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| Error::internal("cannot open ACME state"))
    }

    fn save(&self, key: &Sealer, record: &Record) -> Result<()> {
        crate::prepare_private_dir(&self.dir)?;
        let tmp = self.dir.join("pending");
        let sealed = key
            .seal(&serde_json::to_vec(record).map_err(|_| Error::internal("ACME state encoding"))?);
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(Error::internal)?;
        f.write_all(&sealed)
            .and_then(|()| f.sync_all())
            .and_then(|()| fs::rename(tmp, self.dir.join("dashboard.sealed")))
            .and_then(|()| fs::File::open(&self.dir)?.sync_all())
            .map_err(Error::internal)
    }

    fn command(&self, c: &Config) -> Command {
        // Keep secrets out of argv, diagnostics, audit and process output.
        let mut cmd = Command::new("/usr/bin/lego");
        cmd.env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(&self.dir)
            .args([
                "run",
                "--accept-tos",
                "--key-type",
                "EC256",
                "--renew-force",
                "--no-random-sleep",
                "--path",
                ".",
                "--email",
                &c.email,
                "--domains",
                &c.domain,
            ]);
        let directory = DIRECTORY;
        #[cfg(test)]
        let directory = if let Some(ca) = &self.pebble {
            cmd.env("LEGO_CA_CERTIFICATES", ca)
                .env("SSL_CERT_FILE", ca)
                .env("CLOUDFLARE_BASE_URL", "https://127.0.0.1:9443/client/v4");
            "https://localhost:14000/dir"
        } else {
            directory
        };
        cmd.args(["--server", directory]);
        match c.method.as_str() {
            "http" => {
                cmd.args(["--http", "--http.webroot", "webroot"]);
            }
            "cloudflare" => {
                cmd.args(["--dns", "cloudflare"])
                    .env("CF_DNS_API_TOKEN", &c.secret);
            }
            "rfc2136" => {
                cmd.args(["--dns", "dnsupdate"])
                    .env("DNSUPDATE_NAMESERVER", &c.nameserver)
                    .env("DNSUPDATE_TSIG_KEY", &c.key_name)
                    .env("DNSUPDATE_TSIG_SECRET", &c.secret)
                    .env("DNSUPDATE_TSIG_ALGORITHM", "hmac-sha256.");
            }
            _ => unreachable!(),
        }
        cmd
    }

    async fn issue(&self, c: &Config) -> Option<Bundle> {
        if !c.valid(self.http) {
            return None;
        }
        crate::prepare_private_dir(&self.dir.join("webroot")).ok()?;
        let status = tokio::time::timeout(Duration::from_secs(600), self.command(c).status())
            .await
            .ok()?
            .ok()?;
        if !status.success() {
            return None;
        }
        let dir = self.dir.join("certificates");
        let read = |ext: &str| fs::read_to_string(dir.join(format!("{}.{ext}", c.domain))).ok();
        Some(Bundle {
            domain: c.domain.clone(),
            chain: read("crt")?,
            key: read("key")?,
        })
    }
}

fn warning(failed: bool, remaining: Option<i64>) -> u8 {
    match remaining {
        Some(t) if t <= 0 => 4,
        Some(t) if t <= 3 * DAY => 3,
        Some(t) if t <= 14 * DAY => 2,
        _ if failed => 1,
        _ => 0,
    }
}
fn due(from: i64, until: i64, at: i64) -> bool {
    until - at <= (until - from) / 3
}

impl Service {
    async fn tick(&self, state: &AppState, at: i64) -> Result<()> {
        let _lock = self.work.lock().await;
        let mut r = self.load(&state.sealer)?;
        let Some(c) = r.config.as_ref() else {
            return Ok(());
        };
        let certs = state.certificates.as_ref().expect("TLS service");
        let mut public = r.active.as_ref().and_then(|b| b.verify(self.roots.clone()));
        let renew = public
            .as_ref()
            .is_none_or(|p| p.name != c.domain || due(p.from, p.until, at));
        let expiry = public.as_ref().map(|p| p.until);
        *certs.public.write().expect("certificate lock") = public.take();
        if renew && at >= r.retry {
            // Reserve the retry window before contacting the CA, including
            // across restarts. A failed renewal never replaces a good key.
            r.retry = at + 6 * 3600;
            self.save(&state.sealer, &r)?;
            let bundle = self.issue(c).await;
            if let Some(next) = bundle.as_ref().and_then(|b| b.verify(self.roots.clone())) {
                r.active = bundle;
                r.failed = false;
                r.warned = 0;
                r.retry = 0;
                self.save(&state.sealer, &r)?;
                *certs.public.write().expect("certificate lock") = Some(next);
                return Ok(());
            }
            r.failed = true;
            self.save(&state.sealer, &r)?;
        }
        let level = warning(
            r.failed,
            expiry
                .map(|t| t - at)
                .or_else(|| r.active.as_ref().map(|_| 0)),
        );
        if level > r.warned {
            let text = match level {
                4 => "The public certificate is unavailable. Use the private dashboard address.",
                3 => "The public certificate expires within three days. Check renewal immediately.",
                2 => "The public certificate expires within fourteen days. Check renewal.",
                _ => {
                    "Certificate issuance failed. Check DNS credentials or public HTTP reachability. Automatic retries are enabled."
                }
            };
            crate::dashboard::notify(
                state,
                if level >= 3 {
                    NotificationLevel::Error
                } else {
                    NotificationLevel::Warning
                },
                "Dashboard certificate".into(),
                text.into(),
            )
            .await?;
            r.warned = level;
            self.save(&state.sealer, &r)?;
        }
        Ok(())
    }
}

pub fn start(state: &mut AppState, dir: PathBuf, http: bool) {
    let svc = Arc::new(Service::new(dir, http));
    // Load the last good identity before accepting the first handshake.
    if let Ok(r) = svc.load(&state.sealer)
        && let Some(b) = r.active
        && let Some(certs) = state.certificates.as_ref()
    {
        *certs.public.write().expect("certificate lock") = b.verify(svc.roots.clone());
    }
    state.trusted = Some(svc.clone());
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            if svc.tick(&state, now()).await.is_err() {
                tracing::error!("dashboard certificate check failed")
            }
            tokio::select! { _=svc.wake.notified()=>(),_=tokio::time::sleep(Duration::from_secs(1800))=>() }
        }
    });
}

pub fn challenges(dir: &Path) -> Router {
    let path = dir.join("webroot/.well-known/acme-challenge");
    Router::new().route(
        "/.well-known/acme-challenge/{token}",
        get(move |Param(token): Param<String>| async move {
            if !(20..=256).contains(&token.len())
                || !token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            {
                return Err(StatusCode::NOT_FOUND);
            }
            tokio::fs::read_to_string(path.join(token))
                .await
                .map_err(|_| StatusCode::NOT_FOUND)
        }),
    )
}
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/settings/certificate", get(read).put(update))
}
fn service(state: &AppState) -> Result<&Service> {
    state
        .trusted
        .as_deref()
        .ok_or_else(|| Error::bad_request("tls-required", "HTTPS is required"))
}
async fn read(State(state): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let svc = service(&state)?;
    let r = svc.load(&state.sealer)?;
    let public = state
        .certificates
        .as_ref()
        .expect("TLS service")
        .public
        .read()
        .expect("certificate lock");
    let active = public
        .as_ref()
        .filter(|p| p.select(&p.name, now()).is_some());
    Ok(Json(
        json!({"domain":r.config.as_ref().map(|c|&c.domain),"method":r.config.as_ref().map(|c|&c.method),
        "active":active.map(|p|&p.name),"expires":active.map(|p|p.until),"http":svc.http,"failed":r.failed,"busy":svc.work.try_lock().is_err(),"nextRetry":r.retry}),
    ))
}

async fn update(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    body: axum::body::Bytes,
) -> Result<StatusCode> {
    let svc = service(&state)?;
    // Never echo a JSON deserialization error containing credential bytes.
    let bad = || {
        Error::bad_request(
            "request-invalid",
            "Check the domain, email, verification method and terms.",
        )
    };
    if body.len() > 4096 {
        return Err(bad());
    }
    let config: Option<Config> = serde_json::from_slice(&body).map_err(|_| bad())?;
    if config.as_ref().is_some_and(|c| !c.valid(svc.http)) {
        return Err(bad());
    }
    let lock = svc
        .work
        .try_lock()
        .map_err(|_| Error::bad_request("busy", "A certificate request is running."))?;
    let mut r = Record::default();
    let enabled = config.is_some();
    if enabled {
        r.active = svc.load(&state.sealer)?.active;
        r.config = config;
    }
    svc.save(&state.sealer, &r)?;
    if !enabled {
        *state
            .certificates
            .as_ref()
            .expect("TLS service")
            .public
            .write()
            .expect("certificate lock") = None;
    }
    drop(lock);
    svc.wake.notify_one();
    audit(
        &state,
        Some(admin.account.name),
        if enabled {
            "certificate-configure"
        } else {
            "certificate-disable"
        },
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Config {
        Config {
            domain: "box.example.com".into(),
            email: "admin@example.com".into(),
            method: "http".into(),
            secret: String::new(),
            nameserver: String::new(),
            key_name: String::new(),
            accept_terms: true,
        }
    }
    #[test]
    fn only_a_single_public_hostname_and_configured_http() {
        let mut c = config();
        assert!(c.valid(true));
        assert!(!c.valid(false));
        for bad in [
            "*.example.org",
            "a/../../b",
            "home.local",
            "home.internal",
            "foo.home.arpa",
            "foo..org",
            "foo.org,bar.org",
            "127.0.0.1",
            "--help",
            "-a.example.org",
        ] {
            c.domain = bad.into();
            assert!(!c.valid(true));
        }
    }

    #[test]
    fn dns_credentials_are_sealed_and_never_part_of_argv() {
        let d = tempfile::tempdir().unwrap();
        let svc = Service::new(d.path().into(), false);
        let key = Sealer::for_tests();
        for (provider, var) in [
            ("cloudflare", "CF_DNS_API_TOKEN"),
            ("rfc2136", "DNSUPDATE_TSIG_SECRET"),
        ] {
            let mut c = config();
            c.method = provider.into();
            assert!(!c.valid(false));
            c.secret = data_encoding::BASE64.encode(b"test credential only");
            c.nameserver = "ns.example.org:53".into();
            c.key_name = "acme.".into();
            assert!(c.valid(false));
            let cmd = svc.command(&c);
            assert!(
                cmd.as_std()
                    .get_args()
                    .all(|v| !v.to_string_lossy().contains(&c.secret))
            );
            assert!(
                cmd.as_std()
                    .get_envs()
                    .any(|(k, v)| k == var && v == Some(std::ffi::OsStr::new(&c.secret)))
            );
            svc.save(
                &key,
                &Record {
                    config: Some(c.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
            let bytes = fs::read(d.path().join("dashboard.sealed")).unwrap();
            assert!(
                !bytes
                    .windows(c.secret.len())
                    .any(|s| s == c.secret.as_bytes())
            );
            assert!(svc.load(&key).unwrap().config.unwrap().secret == c.secret);
            assert!(svc.load(&Sealer::for_tests()).is_err());
        }
    }
    #[test]
    fn renewal_and_warning_boundaries() {
        assert!(!due(0, 90 * DAY, 60 * DAY - 1));
        assert!(due(0, 90 * DAY, 60 * DAY));
        assert_eq!(warning(false, None), 0);
        assert_eq!(warning(true, None), 1);
        assert_eq!(warning(true, Some(14 * DAY)), 2);
        assert_eq!(warning(true, Some(3 * DAY)), 3);
        assert_eq!(warning(false, Some(0)), 4);
    }

    // Isolated KVM fixture only. Pebble validates the webroot via loopback.
    #[tokio::test]
    #[ignore = "requires local Pebble, its root, lego and isolated DNS"]
    async fn pebble_and_pinned_pairing() {
        use crate::tls::{Identity, Pki};
        use enzimos_server_link as link;
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        use tokio::net::TcpListener;
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let d = tempfile::tempdir().unwrap();
        let mut svc = Service::new(d.path().join("acme"), true);
        svc.pebble = Some("/cert.pem".into());
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_file("/root.pem").unwrap())
            .unwrap();
        svc.roots = Arc::new(roots);
        let listener = TcpListener::bind("127.0.0.1:5002").await.unwrap();
        let app = challenges(&svc.dir);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let pki = Arc::new(Pki::new(d.path().join("tls")));
        let identity = Identity {
            hostname: "tower".into(),
            addresses: vec![],
        };
        pki.ensure_current(&identity, time::OffsetDateTime::now_utc())
            .unwrap();
        let https = serve::https_config(&pki, &identity).unwrap();
        let browser = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let device = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = browser.local_addr().unwrap().port();
        let system = Arc::new(crate::system::FixedSystem::default());
        system.set("storage", json!({"shares":[]}));
        let state = AppState::for_tests(None)
            .0
            .with_system(system)
            .with_pki(pki.clone())
            .with_certificates(https.certificates.clone())
            .with_device_port(device.local_addr().unwrap().port());
        let app = crate::router(state.clone());
        tokio::spawn(serve::serve(
            browser,
            https.browser,
            app.clone(),
            std::future::pending(),
        ));
        tokio::spawn(serve::serve(
            device,
            https.device,
            app,
            std::future::pending(),
        ));
        let local =
            link::client::Client::pinned("localhost", port, &pki.ca_pem().unwrap(), None).unwrap();
        let response=local.send("POST","/api/v1/setup",Some(serde_json::to_vec(&json!({"setupToken":"test-setup-code","name":"anna","password":"correct horse battery"})).unwrap())).await.unwrap();
        assert!(response.status().is_success());
        svc.save(
            &state.sealer,
            &Record {
                config: Some(config()),
                ..Default::default()
            },
        )
        .unwrap();
        svc.tick(&state, now()).await.unwrap();
        let issued = svc
            .load(&state.sealer)
            .unwrap()
            .active
            .expect("Pebble HTTP validation");
        assert!(
            issued
                .verify(Arc::new(RootCertStore::from_iter(
                    webpki_roots::TLS_SERVER_ROOTS.iter().cloned()
                )))
                .is_none()
        );
        let host = "box.example.com";
        let public = issued.verify(svc.roots.clone()).unwrap();
        assert!(public.select(host, public.until).is_none());
        assert!(public.select("localhost", now()).is_none());
        let browser = rustls::ClientConfig::builder_with_provider(serve::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates((*svc.roots).clone())
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(browser));
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        connector
            .connect(ServerName::try_from(host).unwrap(), tcp)
            .await
            .unwrap();
        println!("PEBBLE_BROWSER_OK");
        let account = state
            .store
            .run(|db| crate::store::account_by_name(db, "anna"))
            .await
            .unwrap()
            .unwrap();
        let (id, code, _) =
            crate::devices::begin(&state, &account, "test".into(), false, false).unwrap();
        let mut paired = link::finish_started(
            host,
            port,
            &id,
            &pki.ca_fingerprint().unwrap(),
            &code,
            &[enzimos_server_protocol::DeviceFeature::Notifications],
        )
        .await
        .unwrap();
        paired.refresh().await.unwrap();
        *https.certificates.public.write().unwrap() = None;
        paired.refresh().await.unwrap();
        local.connect().await.unwrap();
        println!("PAKE_MTLS_FALLBACK_OK");
        svc.tick(&state, now()).await.unwrap();
        assert!(https.certificates.public.read().unwrap().is_some());
        println!("RELOAD_OK");
        // Advance the scheduler only. Public chain checks still use real time.
        let at = public.until - 13 * DAY;
        svc.http = false;
        svc.tick(&state, at).await.unwrap();
        let failed = svc.load(&state.sealer).unwrap();
        assert!(failed.failed && failed.retry > at && failed.warned == 2);
        assert!(https.certificates.public.read().unwrap().is_some());
        svc.tick(&state, at + 1).await.unwrap();
        let alerts = state
            .store
            .run(|db| crate::store::notifications(db, 100))
            .await
            .unwrap();
        assert_eq!(
            alerts
                .iter()
                .filter(|n| n.title == "Dashboard certificate")
                .count(),
            1
        );
        svc.http = true;
        svc.tick(&state, failed.retry).await.unwrap();
        let renewed = svc.load(&state.sealer).unwrap();
        assert!(
            !renewed.failed && renewed.warned == 0 && renewed.active.unwrap().chain != issued.chain
        );
        paired.refresh().await.unwrap();
        println!("RENEWAL_AND_ALERT_OK");
        // Exercise both provider adapters against an isolated authoritative
        // server and a Cloudflare-compatible API. No propagation bypass.
        for (domain, method, credential) in [
            ("ns1.example.com", "rfc2136", "TEST_KEY"),
            ("cf.example.com", "cloudflare", "TEST_TOKEN"),
        ] {
            let mut c = config();
            c.domain = domain.into();
            c.method = method.into();
            c.secret = std::env::var(credential).unwrap();
            c.nameserver = "127.0.0.1:53".into();
            c.key_name = "acme.".into();
            let b = svc.issue(&c).await.expect("DNS-01 issuance");
            assert!(b.verify(svc.roots.clone()).is_some());
            println!("DNS_OK {method}");
        }
    }
}
