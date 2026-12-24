//! The installer's web pages, over HTTPS. Two doors lead to them. The first
//! is for the server's own screen: it listens on this computer alone and
//! wants the token that only the screen's program can read. The second, open
//! only for an installation from another computer, listens on private network
//! addresses and wants the six digits the server's screen shows.
//!
//! The second door gives nothing away before the code was right. After three
//! wrong codes the code changes and the door stays shut for a while, longer
//! each time. A right code is used up, and opens one session: the one before
//! it ends. The recovery key never goes through this door.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use crate::engine::log;
use crate::keyboards::KEYBOARDS;
use crate::plan;
use crate::session::{Draft, Phase, Power, Session, Way, Who};
use crate::texts::{LANGUAGES, Text};

const COOKIE: &str = "__Host-enzimos-installer";
const BODY: usize = 4 * 1024;
const REQUEST_TIME: Duration = Duration::from_secs(10);
const HEAD_TIME: Duration = Duration::from_secs(30);
/// Connections at the same time, and how many of them one computer may have.
const CONNECTIONS: usize = 48;
const CONNECTIONS_EACH: usize = 12;
/// Wrong codes before the code changes.
const TRIES: u8 = 3;
const FIRST_WAIT: u64 = 10;
const LONGEST_WAIT: u64 = 300;
/// A page nobody used for this long while choosing has to enter a new code.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// The second door closes this long after the installation.
const AFTERWARDS: Duration = Duration::from_secs(60 * 60);
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                   font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'";

type Answer = Response<Full<Bytes>>;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the operating system's random generator failed");
    bytes
}

fn digits(count: usize) -> String {
    let mut text = String::new();
    while text.len() < count {
        // 250 is the last multiple of 10: every digit is as likely.
        text.extend(
            random::<32>()
                .iter()
                .filter(|byte| **byte < 250)
                .map(|byte| char::from(b'0' + byte % 10)),
        );
    }
    text.truncate(count);
    text
}

fn token() -> String {
    random::<32>().iter().map(|b| format!("{b:02x}")).collect()
}

fn same(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// The browser that entered the code.
struct Guest {
    token: String,
    who: String,
    seen: Instant,
}

/// The second door's lock.
struct Lock {
    code: String,
    wrong: u8,
    waits: u32,
    shut_until: Option<Instant>,
    guest: Option<Guest>,
}

impl Lock {
    fn new() -> Self {
        Self {
            code: digits(6),
            wrong: 0,
            waits: 0,
            shut_until: None,
            guest: None,
        }
    }

    fn shut_for(&self, now: Instant) -> Option<Duration> {
        self.shut_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    /// A new session's token for the right code.
    fn open(&mut self, code: &str, who: String, now: Instant) -> Option<String> {
        if self.shut_for(now).is_some() {
            return None;
        }
        if !same(code, &self.code) {
            self.wrong += 1;
            if self.wrong >= TRIES {
                let wait = (FIRST_WAIT << self.waits.min(8)).min(LONGEST_WAIT);
                self.waits += 1;
                self.wrong = 0;
                self.code = digits(6);
                self.shut_until = Some(now + Duration::from_secs(wait));
            }
            return None;
        }
        let token = token();
        *self = Self::new();
        self.guest = Some(Guest {
            token: token.clone(),
            who,
            seen: now,
        });
        Some(token)
    }

    /// Whose session `token` is; using it keeps it open.
    fn guest(&mut self, token: &str, now: Instant) -> Option<String> {
        let guest = self.guest.as_mut().filter(|g| same(token, &g.token))?;
        guest.seen = now;
        Some(guest.who.clone())
    }
}

#[derive(Debug)]
struct Certificate {
    key: Arc<CertifiedKey>,
    pem: String,
    /// How the browser's certificate viewer begins the SHA-256 fingerprint:
    /// 64 bits, few enough to compare and too many to forge.
    fingerprint: String,
}

/// Made at every start and never stored. The dates hold on a computer whose
/// clock is wrong.
fn certificate(names: Vec<SanType>) -> Result<Certificate, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "enzimOS Server installer");
    params.subject_alt_names = names;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.not_before = rcgen::date_time_ymd(2000, 1, 1);
    params.not_after = rcgen::date_time_ymd(2049, 12, 31);
    let certificate = params.self_signed(&key)?;
    let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let private = rustls::crypto::aws_lc_rs::sign::any_supported_type(&private)?;
    let digest = Sha256::digest(certificate.der());
    let fingerprint: Vec<_> = digest[..8].iter().map(|b| format!("{b:02X}")).collect();
    Ok(Certificate {
        pem: certificate.pem(),
        key: Arc::new(CertifiedKey::new(vec![certificate.der().clone()], private)),
        fingerprint: fingerprint.join(" "),
    })
}

/// The second door's certificate, which changes with the addresses.
#[derive(Debug, Default)]
struct Current(RwLock<Option<Certificate>>);

impl ResolvesServerCert for Current {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let certificate = self.0.read().unwrap_or_else(PoisonError::into_inner);
        certificate.as_ref().map(|c| Arc::clone(&c.key))
    }
}

fn tls(resolver: Arc<dyn ResolvesServerCert>) -> Result<TlsAcceptor, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);

impl ResolvesServerCert for Fixed {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// An address of a home or office network. Shared provider addresses
/// (100.64.0.0/10) are not: other customers can reach them.
fn is_private(ip: IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v4) if v4.is_private())
}

/// This computer's private addresses, and whether it only has others.
fn addresses() -> (Vec<Ipv4Addr>, bool) {
    let all: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .map(|i| i.ip())
        .filter(|ip| !ip.is_loopback())
        .collect();
    let mut private: Vec<Ipv4Addr> = all
        .iter()
        .filter(|ip| is_private(**ip))
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) => Some(*v4),
            IpAddr::V6(_) => None,
        })
        .collect();
    private.dedup();
    let public = private.is_empty()
        && all
            .iter()
            .any(|ip| matches!(ip, IpAddr::V4(v4) if !v4.is_link_local()));
    (private, public)
}

/// Which door a request came through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Door {
    Here,
    Elsewhere,
}

/// What the server's own screen shows about the second door.
pub struct Sign {
    pub addresses: Vec<String>,
    /// The computer has an address, but a public one.
    pub public: bool,
    pub fingerprint: String,
    /// Empty while the door is shut.
    pub code: String,
    pub shut_for: Option<u64>,
    pub guest: Option<String>,
}

pub struct Web {
    session: Arc<Session>,
    pages: PathBuf,
    /// The server's own screen: its token, its cookie and when it last asked.
    pub screen_token: String,
    screen_cookie: String,
    screen_seen: Mutex<Option<Instant>>,
    lock: Mutex<Lock>,
    certificate: Arc<Current>,
    network: Mutex<(Vec<Ipv4Addr>, bool)>,
    connections: Mutex<Vec<IpAddr>>,
    port: u16,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The first door, as the screen's program needs it.
pub struct Screen {
    pub origin: String,
    pub certificate: String,
}

impl Web {
    /// Opens the first door at once, and the second one while the
    /// installation is done from another computer, at `port`.
    pub fn start(
        session: Arc<Session>,
        pages: &Path,
        port: u16,
        here_port: u16,
    ) -> Result<(Arc<Self>, Screen), Box<dyn std::error::Error>> {
        let web = Arc::new(Self {
            session,
            pages: pages.to_owned(),
            screen_token: digits(32),
            screen_cookie: token(),
            screen_seen: Mutex::new(None),
            lock: Mutex::new(Lock::new()),
            certificate: Arc::default(),
            network: Mutex::default(),
            connections: Mutex::default(),
            port,
        });
        let own = certificate(vec![SanType::DnsName("localhost".try_into()?)])?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, here_port)))?;
        let authority = format!("localhost:{}", listener.local_addr()?.port());
        let screen = Screen {
            origin: format!("https://{authority}"),
            certificate: own.pem,
        };
        let here = tls(Arc::new(Fixed(own.key)))?;
        let there = tls(Arc::clone(&web.certificate) as _)?;
        runtime.spawn(Arc::clone(&web).listen(listener, here, authority, Door::Here));
        runtime.spawn(Arc::clone(&web).follow_network(there));
        // The doors stay open until the process ends.
        std::thread::spawn(move || runtime.block_on(std::future::pending::<()>()));
        Ok((web, screen))
    }

    /// When the server's own screen last asked for something.
    pub fn screen_seen(&self) -> Option<Instant> {
        *held(&self.screen_seen)
    }

    fn authority(&self, address: Ipv4Addr) -> String {
        match self.port {
            443 => address.to_string(),
            port => format!("{address}:{port}"),
        }
    }

    pub fn sign(&self) -> Sign {
        let (addresses, public) = held(&self.network).clone();
        let lock = held(&self.lock);
        let shut_for = lock.shut_for(Instant::now());
        let certificate = self.certificate.0.read();
        let certificate = certificate.unwrap_or_else(PoisonError::into_inner);
        Sign {
            addresses: addresses
                .iter()
                .map(|a| format!("https://{}", self.authority(*a)))
                .collect(),
            public,
            fingerprint: certificate
                .as_ref()
                .map(|c| c.fingerprint.clone())
                .unwrap_or_default(),
            code: match shut_for {
                Some(_) => String::new(),
                None => lock.code.clone(),
            },
            shut_for: shut_for.map(|left| left.as_secs() + 1),
            guest: lock.guest.as_ref().map(|g| g.who.clone()),
        }
    }

    /// Ends the other computer's session and shows a new code.
    pub fn disconnect(&self) {
        *held(&self.lock) = Lock::new();
    }

    /// Whether the second door should be open now.
    fn open(&self) -> bool {
        let state = self.session.state();
        state.way == Way::Web
            && state
                .finished
                .is_none_or(|finished| finished.elapsed() < AFTERWARDS)
    }

    /// Opens the second door on every private address, and closes it where an
    /// address went away or when it isn't needed any more.
    async fn follow_network(self: Arc<Self>, acceptor: TlsAcceptor) {
        let mut open: BTreeMap<Ipv4Addr, tokio::task::JoinHandle<()>> = BTreeMap::new();
        loop {
            let (mut wanted, public) = addresses();
            if !self.open() {
                wanted.clear();
            }
            let known: Vec<_> = held(&self.network).0.clone();
            if wanted != known {
                let names = wanted.iter().map(|a| SanType::IpAddress((*a).into()));
                match certificate(names.collect()) {
                    Ok(new) => {
                        *self
                            .certificate
                            .0
                            .write()
                            .unwrap_or_else(PoisonError::into_inner) = Some(new);
                    }
                    Err(e) => log(&format!("certificate: {e}")),
                }
            }
            open.retain(|address, task| {
                let keep = wanted.contains(address) && !task.is_finished();
                if !keep {
                    task.abort();
                }
                keep
            });
            for address in &wanted {
                if open.contains_key(address) {
                    continue;
                }
                match TcpListener::bind((*address, self.port)).await {
                    Ok(listener) => {
                        let task = Arc::clone(&self).listen(
                            listener,
                            acceptor.clone(),
                            self.authority(*address),
                            Door::Elsewhere,
                        );
                        open.insert(*address, tokio::spawn(task));
                    }
                    Err(e) => log(&format!("{address}: {e}")),
                }
            }
            wanted.retain(|address| open.contains_key(address));
            *held(&self.network) = (wanted, public);
            self.forget_idle();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    fn forget_idle(&self) {
        let choosing = matches!(self.session.state().phase, Phase::Choosing);
        let mut lock = held(&self.lock);
        if choosing && lock.guest.as_ref().is_some_and(|g| g.seen.elapsed() > IDLE) {
            lock.guest = None;
        }
    }

    async fn listen(
        self: Arc<Self>,
        listener: TcpListener,
        acceptor: TlsAcceptor,
        authority: String,
        door: Door,
    ) {
        let authority: Arc<str> = authority.into();
        // Closing the listener ends its connections too.
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            while tasks.try_join_next().is_some() {}
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let ip = peer.ip().to_canonical();
            if (door == Door::Elsewhere && !is_private(ip)) || !self.admit(ip) {
                continue;
            }
            let (web, acceptor) = (Arc::clone(&self), acceptor.clone());
            let authority = Arc::clone(&authority);
            tasks.spawn(async move {
                let leave = Leave(Arc::clone(&web), ip);
                web.connection(stream, peer, acceptor, authority, door)
                    .await;
                drop(leave);
            });
        }
    }

    fn admit(&self, ip: IpAddr) -> bool {
        let mut all = held(&self.connections);
        let own = all.iter().filter(|other| **other == ip).count();
        let room = all.len() < CONNECTIONS && own < CONNECTIONS_EACH;
        if room {
            all.push(ip);
        }
        room
    }

    async fn connection(
        self: Arc<Self>,
        stream: TcpStream,
        peer: SocketAddr,
        acceptor: TlsAcceptor,
        authority: Arc<str>,
        door: Door,
    ) {
        let Ok(Ok(stream)) = tokio::time::timeout(REQUEST_TIME, acceptor.accept(stream)).await
        else {
            return;
        };
        let service = hyper::service::service_fn(move |request| {
            let (web, authority) = (Arc::clone(&self), Arc::clone(&authority));
            async move {
                let answer = web.answer(request, &authority, door, peer.ip().to_canonical());
                let answer = tokio::time::timeout(REQUEST_TIME, answer).await;
                let mut answer = answer.unwrap_or_else(|_| empty(StatusCode::REQUEST_TIMEOUT));
                protect(answer.headers_mut());
                Ok::<_, std::convert::Infallible>(answer)
            }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEAD_TIME)
            .max_buf_size(16 * 1024)
            .serve_connection(TokioIo::new(stream), service)
            .await;
    }

    async fn answer(
        &self,
        request: Request<Incoming>,
        authority: &str,
        door: Door,
        peer: IpAddr,
    ) -> Answer {
        if !addressed(request.headers(), authority) {
            return empty(StatusCode::MISDIRECTED_REQUEST);
        }
        let path = request.uri().path().to_owned();
        let get = request.method() == Method::GET;
        let Some(action) = path.strip_prefix("/api/").map(str::to_owned) else {
            return if get {
                self.page(&path)
            } else {
                empty(StatusCode::METHOD_NOT_ALLOWED)
            };
        };
        if get {
            return match self.session_of(request.headers(), door) {
                None => self.closed(door),
                Some(_) if action == "state" => reply(StatusCode::OK, &self.view(door)),
                Some(_) if action == "log" => text_file(self.session.log()),
                Some(_) => empty(StatusCode::NOT_FOUND),
            };
        }
        if request.method() != Method::POST || !from_our_page(request.headers(), authority) {
            return empty(StatusCode::FORBIDDEN);
        }
        let session = self.session_of(request.headers(), door);
        let browser = device(request.headers());
        let Ok(body) = Limited::new(request.into_body(), BODY).collect().await else {
            return empty(StatusCode::PAYLOAD_TOO_LARGE);
        };
        let body = body.to_bytes();
        if action == "session" {
            return self.enter(&body, door, format!("{peer}{browser}"));
        }
        match session {
            None => self.closed(door),
            Some(who) => match self.act(&action, &body, door, &who) {
                Ok(Ok(())) => reply(StatusCode::OK, &self.view(door)),
                Ok(Err(problem)) => reply(StatusCode::CONFLICT, &json!({ "problem": problem })),
                Err(status) => empty(status),
            },
        }
    }

    /// Who the request's cookie belongs to.
    fn session_of(&self, headers: &HeaderMap, door: Door) -> Option<String> {
        let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
        let token = cookies
            .split(';')
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(name, _)| *name == COOKIE)?
            .1;
        match door {
            Door::Here => {
                if !same(token, &self.screen_cookie) {
                    return None;
                }
                *held(&self.screen_seen) = Some(Instant::now());
                Some(String::new())
            }
            Door::Elsewhere => held(&self.lock).guest(token, Instant::now()),
        }
    }

    fn enter(&self, body: &[u8], door: Door, who: String) -> Answer {
        #[derive(Deserialize)]
        struct Code {
            code: String,
        }
        let Ok(Code { code }) = serde_json::from_slice(body) else {
            return empty(StatusCode::BAD_REQUEST);
        };
        let cookie = match door {
            Door::Here => same(&code, &self.screen_token).then(|| self.screen_cookie.clone()),
            Door::Elsewhere => {
                let code: String = code.chars().filter(char::is_ascii_digit).collect();
                held(&self.lock).open(&code, who, Instant::now())
            }
        };
        let Some(cookie) = cookie else {
            return self.closed(door);
        };
        let mut answer = reply(StatusCode::OK, &json!({}));
        let cookie = format!("{COOKIE}={cookie}; Path=/; Secure; HttpOnly; SameSite=Strict");
        if let Ok(cookie) = cookie.parse() {
            answer.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        answer
    }

    /// What a browser without a session learns: how long to wait.
    fn closed(&self, door: Door) -> Answer {
        let wait = match door {
            Door::Here => None,
            Door::Elsewhere => held(&self.lock).shut_for(Instant::now()),
        };
        reply(
            StatusCode::UNAUTHORIZED,
            &json!({ "wait": wait.map(|w| w.as_secs() + 1) }),
        )
    }

    fn act(
        &self,
        action: &str,
        body: &[u8],
        door: Door,
        who: &str,
    ) -> Result<Result<(), Text>, StatusCode> {
        fn read<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, StatusCode> {
            serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST)
        }
        #[derive(Deserialize)]
        struct Install {
            disk: String,
            erase: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct End {
            action: Power,
            #[serde(default)]
            without_key: bool,
        }
        #[derive(Deserialize)]
        struct Turn {
            way: Way,
        }
        let here = door == Door::Here;
        let session = &self.session;
        match action {
            "draft" => return Ok(session.choose(read::<Draft>(body)?)),
            "check" => return Ok(session.check()),
            "rescan" => session.look(),
            "install" => {
                let who_asks = if here { Who::Here } else { Who::Elsewhere };
                let install: Install = read(body)?;
                return Ok(session.begin(who_asks, who, &install.disk, &install.erase));
            }
            "stop" => session.stop(),
            "again" => session.again(),
            "power" => {
                let end: End = read(body)?;
                return Ok(session.power(end.action, end.without_key));
            }
            "key-written" if here => session.key_written(),
            "disconnect" if here => self.disconnect(),
            "way" if here => {
                let way = read::<Turn>(body)?.way;
                if way != Way::Web {
                    self.disconnect();
                }
                session.go(way);
            }
            _ => return Err(StatusCode::NOT_FOUND),
        }
        Ok(Ok(()))
    }

    fn view(&self, door: Door) -> Value {
        let here = door == Door::Here;
        let sign = here.then(|| self.sign());
        let state = self.session.state();
        let phase = match &state.phase {
            Phase::Choosing => json!({ "name": "choosing" }),
            Phase::Countdown { begins, from, .. } => json!({
                "name": "countdown",
                "seconds": begins.saturating_duration_since(Instant::now()).as_secs() + 1,
                "from": from,
            }),
            Phase::Installing { step, percent } => json!({
                "name": "installing", "step": step, "percent": percent,
            }),
            Phase::Failed(failure) => json!({
                "name": "failed",
                "step": failure.step,
                "changed": failure.changed,
                "text": failure.text,
                "detail": failure.detail,
            }),
            Phase::Done(installed) => json!({
                "name": "done",
                "tpm": installed.tpm,
                "fingerprint": installed.fingerprint,
                "keyWritten": state.key_written,
                // The recovery key is for the server's own screen alone.
                "recoveryKey": here.then(|| installed.recovery_key.as_str()),
            }),
            Phase::Over(action) => json!({ "name": "over", "action": action }),
        };
        json!({
            "here": here,
            "way": state.way,
            "phase": phase,
            "draft": state.draft,
            "disks": state.disks,
            "tpm": self.session.machine.has_tpm(),
            "networkLength": plan::network_length(),
            "steps": crate::engine::Step::ALL,
            "addresses": plan::addresses(&state.draft.hostname, &state.draft.network),
            "languages": LANGUAGES.map(|(tag, name, _)| json!({ "tag": tag, "name": name })),
            "keyboards": KEYBOARDS.as_slice(),
            "sign": sign.map(|sign| json!({
                "addresses": sign.addresses,
                "public": sign.public,
                "fingerprint": sign.fingerprint,
                "code": sign.code,
                "wait": sign.shut_for,
                "guest": sign.guest,
                "qr": sign.addresses.first().and_then(|a| qr(a)),
            })),
        })
    }

    fn page(&self, path: &str) -> Answer {
        let path = match path {
            "/" => "index.html",
            path => path.trim_start_matches('/'),
        };
        let inside = Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        let kind = match Path::new(path).extension().and_then(|e| e.to_str()) {
            Some("html") => "text/html; charset=utf-8",
            Some("js") => "text/javascript",
            Some("css") => "text/css",
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            _ => return empty(StatusCode::NOT_FOUND),
        };
        match std::fs::read(self.pages.join(path)) {
            Ok(bytes) if inside => {
                let mut answer = Response::new(Full::from(bytes));
                answer
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(kind));
                answer
            }
            _ => empty(StatusCode::NOT_FOUND),
        }
    }
}

struct Leave(Arc<Web>, IpAddr);

impl Drop for Leave {
    fn drop(&mut self) {
        let mut all = held(&self.0.connections);
        if let Some(index) = all.iter().position(|ip| *ip == self.1) {
            all.swap_remove(index);
        }
    }
}

/// Only requests that name this very address: a page whose own name was
/// pointed at this computer has another one here.
fn addressed(headers: &HeaderMap, authority: &str) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    hosts.next().is_some_and(|host| host == authority) && hosts.next().is_none()
}

/// Whether the installer's own page sent this change.
fn from_our_page(headers: &HeaderMap, authority: &str) -> bool {
    let is = |name: &str, value: &str| headers.get(name).is_some_and(|v| v == value);
    is("origin", &format!("https://{authority}"))
        && is("content-type", "application/json")
        && (!headers.contains_key("sec-fetch-site") || is("sec-fetch-site", "same-origin"))
}

/// What kind of computer asks, for the server's screen. Only known words.
fn device(headers: &HeaderMap) -> String {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(part, _)| agent.contains(part))
    .map_or(String::new(), |(_, name)| format!(" ({name})"))
}

fn empty(status: StatusCode) -> Answer {
    let mut answer = Response::new(Full::default());
    *answer.status_mut() = status;
    answer
}

fn reply(status: StatusCode, value: &Value) -> Answer {
    let mut answer = Response::new(Full::from(value.to_string()));
    *answer.status_mut() = status;
    answer.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    answer
}

fn text_file(text: String) -> Answer {
    let mut answer = Response::new(Full::from(text));
    let headers = answer.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"enzimos-server-installer.log\"",
        ),
    ] {
        headers.insert(name, header::HeaderValue::from_static(value));
    }
    answer
}

fn protect(headers: &mut HeaderMap) {
    for (name, value) in [
        ("content-security-policy", CSP),
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        headers.insert(name, header::HeaderValue::from_static(value));
    }
}

/// A QR code of the address alone, never of the code: its side in modules,
/// and the dark ones as an SVG path.
fn qr(address: &str) -> Option<Value> {
    let code = qrcode::QrCode::new(address).ok()?;
    let side = code.width();
    let mut path = String::new();
    for (index, color) in code.to_colors().iter().enumerate() {
        if *color == qrcode::Color::Dark {
            path.push_str(&format!("M{} {}h1v1h-1z", index % side, index / side));
        }
    }
    Some(json!({ "side": side, "path": path }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_codes_change_the_code_and_shut_the_door_longer_each_time() {
        let mut lock = Lock::new();
        let mut now = Instant::now();
        let mut before = 0;
        for _ in 0..8 {
            let code = lock.code.clone();
            for _ in 0..TRIES {
                assert_eq!(lock.open("x", String::new(), now), None);
            }
            let wait = lock.shut_for(now).unwrap();
            assert!(wait.as_secs() >= before && wait.as_secs() <= LONGEST_WAIT);
            before = wait.as_secs();
            // Neither the old code nor the new one opens a shut door.
            let new = lock.code.clone();
            assert_eq!(lock.open(&code, String::new(), now), None);
            assert_eq!(lock.open(&new, String::new(), now), None);
            now += wait;
        }
        let code = lock.code.clone();
        let first = lock.open(&code, "a".into(), now).unwrap();
        assert_eq!(lock.guest(&first, now).as_deref(), Some("a"));
        // A code works once, and a second right one ends the first session.
        assert_eq!(lock.open(&code, "b".into(), now), None);
        let code = lock.code.clone();
        let second = lock.open(&code, "b".into(), now).unwrap();
        assert_eq!(lock.guest(&first, now), None);
        assert_eq!(lock.guest(&second, now).as_deref(), Some("b"));
    }

    #[test]
    fn only_the_installers_own_page_may_change_something() {
        let ours = |name: &'static str, value: &'static str| {
            let mut headers = HeaderMap::new();
            for (name, value) in [
                ("host", "192.168.2.20"),
                ("origin", "https://192.168.2.20"),
                ("content-type", "application/json"),
                (name, value),
            ] {
                headers.insert(name, value.parse().unwrap());
            }
            addressed(&headers, "192.168.2.20") && from_our_page(&headers, "192.168.2.20")
        };
        assert!(ours("sec-fetch-site", "same-origin"));
        assert!(!ours("sec-fetch-site", "cross-site"));
        assert!(!ours("host", "attacker.example"));
        assert!(!ours("origin", "https://attacker.example"));
        assert!(!ours("content-type", "text/plain"));
    }
}
