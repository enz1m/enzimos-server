//! The web page of something that runs in a sandbox, for the administrator
//! who clicked "Open".
//!
//! Each port gets a name of its own, `SERVER-sbx-ID-PORT.local`, and with it
//! an origin that shares nothing with the dashboard. What the sandbox sends is
//! hostile. The proxy only ever talks to the connection that
//! `dev.enzim.Sandboxes1` opened: it follows nothing the sandbox answers.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU16;
use std::os::fd::OwnedFd;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::AppState;
use crate::app_names::{self, strip_dashboard_credentials, strip_hop_by_hop, without_cookie};
use crate::auth::{Admin, Client, audit};
use crate::error;
use crate::sandboxes::{failure, refusal, service};
use crate::vms::session_of_admin;

const COOKIE: &str = "__Host-enzimos-sandbox";
/// Where the ticket goes. The sandbox never sees requests for it.
const DOOR: &str = "/.enzimos-open";
const TICKET_AGE: Duration = Duration::from_secs(60);
/// A name goes when nobody has used it for this long.
const PAGE_AGE: Duration = Duration::from_secs(12 * 3600);
const CHECK: Duration = Duration::from_secs(5);
/// How long an unused connection is kept for the next request.
const SPARE: Duration = Duration::from_secs(20);
/// Requests under way for one visitor, as many as a browser itself would make
/// without HTTP/2.
const AT_ONCE: usize = 6;
const MOST_PAGES: usize = 32;
/// How often a request counts as use of the sandbox.
const TOUCH: Duration = Duration::from_secs(10);

type Hash = [u8; 32];

/// A session of the dashboard that may see one page.
struct Visit {
    host: String,
    sandbox: String,
    port: u16,
    session: Hash,
    used: Mutex<Instant>,
    touched: Mutex<Option<Instant>>,
    spare: Mutex<Vec<(Instant, SendRequest<Body>)>>,
    places: Arc<Semaphore>,
    /// Closed when the session ends, and every connection with it.
    over: tokio::sync::watch::Sender<bool>,
}

struct Ticket {
    host: String,
    session: Hash,
    until: Instant,
}

#[derive(Default)]
struct Pages {
    /// What is behind each name.
    names: HashMap<String, (String, u16, Instant)>,
    tickets: HashMap<Hash, Ticket>,
    /// By the hash of the cookie.
    visits: HashMap<Hash, Arc<Visit>>,
}

static PAGES: LazyLock<Mutex<Pages>> = LazyLock::new(Mutex::default);

fn hash(secret: &str) -> Hash {
    Sha256::digest(secret.as_bytes()).into()
}

/// The names to announce and to have a certificate for.
pub(crate) fn names() -> HashSet<String> {
    let pages = PAGES.lock().expect("sandbox pages");
    pages.names.keys().cloned().collect()
}

pub(crate) fn has(host: &str) -> bool {
    let pages = PAGES.lock().expect("sandbox pages");
    pages.names.contains_key(host)
}

fn name(server: &str, sandbox: &str, port: u16) -> String {
    let end = format!("-sbx-{sandbox}-{port}");
    let mut server = server.to_ascii_lowercase();
    // A label has at most 63 letters.
    server.truncate(63 - end.len());
    format!("{}{end}.local", server.trim_end_matches('-'))
}

#[derive(Serialize)]
pub struct Opened {
    url: String,
}

/// Gives a running sandbox's port a name and lets this session in, once.
pub async fn open(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath((id, port)): UrlPath<(String, NonZeroU16)>,
) -> error::Result<Json<Opened>> {
    let port = port.get();
    // Also refuses an ID that is none, before it becomes part of a name.
    let connection = service().await?.connect(&id, port).await;
    drop(connection.map_err(failure)?);
    let host = name(&state.name(), &id, port);
    let ticket = crate::random::token();
    {
        let mut pages = PAGES.lock().expect("sandbox pages");
        if !pages.names.contains_key(&host) && pages.names.len() >= MOST_PAGES {
            let oldest = pages.names.iter().min_by_key(|(_, (_, _, used))| *used);
            if let Some(oldest) = oldest.map(|(name, _)| name.clone()) {
                pages.forget(&oldest);
            }
        }
        let now = Instant::now();
        pages.names.insert(host.clone(), (id, port, now));
        pages.tickets.retain(|_, t| t.until > now);
        pages.tickets.insert(
            hash(&ticket),
            Ticket {
                host: host.clone(),
                session: signed_in.token_hash,
                until: now + TICKET_AGE,
            },
        );
    }
    app_names::publish(&state).await;
    app_names::settled(&state, &host).await;
    let name = Some(signed_in.account.name);
    audit(&state, name, "sandbox-page", client, "ok").await;
    let url = format!("https://{host}{DOOR}?ticket={ticket}");
    Ok(Json(Opened { url }))
}

impl Pages {
    fn forget(&mut self, host: &str) {
        self.names.remove(host);
        self.tickets.retain(|_, t| t.host != host);
        self.visits.retain(|_, visit| {
            let stays = visit.host != host;
            if !stays {
                visit.over.send_replace(true);
            }
            stays
        });
    }
}

/// Ends visits whose session is over, and forgets names nobody uses. Never
/// returns.
pub(crate) async fn follow(state: AppState) {
    loop {
        tokio::time::sleep(CHECK).await;
        let visits: Vec<(Hash, Arc<Visit>)> = {
            let pages = PAGES.lock().expect("sandbox pages");
            pages.visits.iter().map(|(k, v)| (*k, v.clone())).collect()
        };
        for (key, visit) in visits {
            visit
                .spare
                .lock()
                .expect("spare connections")
                .retain(|(since, sender)| since.elapsed() < SPARE && !sender.is_closed());
            if !allowed(&state, visit.session).await {
                visit.over.send_replace(true);
                PAGES.lock().expect("sandbox pages").visits.remove(&key);
            }
        }
        let old: Vec<String> = {
            let mut pages = PAGES.lock().expect("sandbox pages");
            let names = pages.names.iter();
            let old: Vec<String> = names
                .filter(|(_, (_, _, used))| used.elapsed() > PAGE_AGE)
                .map(|(name, _)| name.clone())
                .collect();
            old.iter().for_each(|name| pages.forget(name));
            old
        };
        if !old.is_empty() {
            app_names::publish(&state).await;
        }
    }
}

/// What a page asks for by itself doesn't prolong the session.
async fn allowed(state: &AppState, session: Hash) -> bool {
    session_of_admin(state, session, false).await
}

fn told(status: StatusCode, text: &'static str) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (status, headers, text).into_response()
}

fn no_answer() -> Response {
    told(
        StatusCode::BAD_GATEWAY,
        "Nothing answers like a web page on this port. It may be starting or stopped, or it isn't a web page.",
    )
}

/// The value of our cookie, when there is exactly one.
fn cookie(headers: &HeaderMap) -> Option<Hash> {
    let mut found = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|field| field.to_str().ok())
        .flat_map(|field| field.split(';'))
        .filter_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='));
    let value = found.next()?;
    found.next().is_none().then(|| hash(value))
}

/// Lets a browser in that brings a ticket, and sends it to the page.
fn enter(host: &str, query: Option<&str>) -> Response {
    let ticket = query.and_then(|q| q.strip_prefix("ticket="));
    let mut pages = PAGES.lock().expect("sandbox pages");
    let ticket = ticket.and_then(|t| pages.tickets.remove(&hash(t)));
    let Some(ticket) = ticket.filter(|t| t.host == host && t.until > Instant::now()) else {
        return told(
            StatusCode::FORBIDDEN,
            "This link works only once and for one minute. Open the page again from the dashboard.",
        );
    };
    let Some((sandbox, port, _)) = pages.names.get(host).cloned() else {
        return no_answer();
    };
    let secret = crate::random::token();
    pages.visits.insert(
        hash(&secret),
        Arc::new(Visit {
            host: host.to_owned(),
            sandbox,
            port,
            session: ticket.session,
            used: Mutex::new(Instant::now()),
            touched: Mutex::default(),
            spare: Mutex::default(),
            places: Arc::new(Semaphore::new(AT_ONCE)),
            over: tokio::sync::watch::Sender::new(false),
        }),
    );
    let headers = [
        (
            header::SET_COOKIE,
            format!("{COOKIE}={secret}; Path=/; Secure; HttpOnly; SameSite=Lax"),
        ),
        (header::LOCATION, "/".to_owned()),
        (header::CACHE_CONTROL, "no-store".to_owned()),
        (header::REFERRER_POLICY, "no-referrer".to_owned()),
    ];
    (StatusCode::SEE_OTHER, headers).into_response()
}

/// Answers a request for one of [`names`].
pub(crate) async fn serve(state: &AppState, host: &str, request: Request) -> Response {
    if request.uri().path() == DOOR {
        return enter(host, request.uri().query());
    }
    let visit = cookie(request.headers()).and_then(|key| {
        let pages = PAGES.lock().expect("sandbox pages");
        pages.visits.get(&key).filter(|v| v.host == host).cloned()
    });
    let Some(visit) = visit else {
        return told(
            StatusCode::FORBIDDEN,
            "Open this page from the dashboard, under Developer.",
        );
    };
    if !allowed(state, visit.session).await {
        return told(
            StatusCode::FORBIDDEN,
            "You are signed out. Sign in to the dashboard and open the page again.",
        );
    }
    let origin = format!("https://{host}");
    let upgrading = request.headers().contains_key(header::UPGRADE);
    // A WebSocket ignores the rules between origins, so another page could
    // open one with this cookie where it counts as the same site.
    if upgrading
        && request
            .headers()
            .get(header::ORIGIN)
            .is_none_or(|o| o.as_bytes() != origin.as_bytes())
    {
        return told(StatusCode::FORBIDDEN, "Cross-origin request refused.");
    }
    visit.note().await;
    visit.pass(request, upgrading, &origin).await
}

impl Visit {
    async fn note(&self) {
        let now = Instant::now();
        *self.used.lock().expect("page use") = now;
        if let Some((_, _, used)) = PAGES
            .lock()
            .expect("sandbox pages")
            .names
            .get_mut(&self.host)
        {
            *used = now;
        }
        {
            let mut touched = self.touched.lock().expect("page use");
            if touched.is_some_and(|at| at.elapsed() < TOUCH) {
                return;
            }
            *touched = Some(now);
        }
        if let Ok(service) = service().await {
            let _ = service.touch(&self.sandbox).await;
        }
    }

    /// A new connection to the port, which ends with the visit.
    async fn connect(&self) -> Result<SendRequest<Body>, Response> {
        let service = service().await.map_err(|_| no_answer())?;
        let fd = service.connect(&self.sandbox, self.port).await;
        let fd = fd.map_err(|e| {
            tracing::debug!(%e, "no connection to a sandbox");
            match refusal(&e) {
                Some(("too-many-calls", _)) => told(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Too many connections to this sandbox. Close one of its pages and try again.",
                ),
                _ => no_answer(),
            }
        })?;
        self.speak(OwnedFd::from(fd)).await.ok_or_else(no_answer)
    }

    async fn speak(&self, fd: OwnedFd) -> Option<SendRequest<Body>> {
        let stream = std::os::unix::net::UnixStream::from(fd);
        stream.set_nonblocking(true).ok()?;
        let stream = tokio::net::UnixStream::from_std(stream).ok()?;
        let (sender, connection) = http1::Builder::new()
            .max_buf_size(256 * 1024)
            .handshake(TokioIo::new(stream))
            .await
            .ok()?;
        let mut over = self.over.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = connection.with_upgrades() => {}
                _ = over.wait_for(|over| *over) => {}
            }
        });
        Some(sender)
    }

    fn spare(&self) -> Option<SendRequest<Body>> {
        let mut spare = self.spare.lock().expect("spare connections");
        while let Some((_, sender)) = spare.pop() {
            if sender.is_ready() {
                return Some(sender);
            }
        }
        None
    }

    async fn pass(
        self: Arc<Self>,
        mut request: Request,
        upgrading: bool,
        origin: &str,
    ) -> Response {
        let browser = upgrading.then(|| hyper::upgrade::on(&mut request));
        let request = inward(request, upgrading, self.port, origin);
        let Ok(place) = self.places.clone().acquire_owned().await else {
            return no_answer();
        };
        // The server in the sandbox may have closed one that waited here. What
        // it didn't take goes over a new one.
        let first = match self.spare().filter(|_| !upgrading) {
            Some(mut sender) => match sender.try_send_request(request).await {
                Ok(response) => Ok((sender, response)),
                Err(mut e) => Err(e.take_message()),
            },
            None => Err(Some(request)),
        };
        let (mut sender, mut response) = match first {
            Ok(done) => done,
            Err(None) => return no_answer(),
            Err(Some(request)) => {
                let mut sender = match self.connect().await {
                    Ok(sender) => sender,
                    Err(why) => return why,
                };
                match sender.send_request(request).await {
                    Ok(response) => (sender, response),
                    Err(_) => return no_answer(),
                }
            }
        };
        let port = self.port;
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            // Something that never asked for it must not get a raw connection.
            let Some(browser) = browser else {
                return no_answer();
            };
            let sandbox = hyper::upgrade::on(&mut response);
            let mut over = self.over.subscribe();
            tokio::spawn(async move {
                let copy = async {
                    if let (Ok(browser), Ok(sandbox)) = (browser.await, sandbox.await) {
                        self.exchange(TokioIo::new(browser), TokioIo::new(sandbox))
                            .await;
                    }
                };
                tokio::select! {
                    () = copy => {}
                    _ = over.wait_for(|over| *over) => {}
                }
            });
        } else {
            tokio::spawn(async move {
                // Once the whole answer was read.
                if sender.ready().await.is_ok() {
                    let mut spare = self.spare.lock().expect("spare connections");
                    spare.push((Instant::now(), sender));
                }
                drop(place);
            });
        }
        let (mut parts, body) = response.into_parts();
        outward(&mut parts.headers, parts.status, origin, port);
        Response::from_parts(parts, Body::new(body))
    }
}

impl Visit {
    /// Passes what a WebSocket carries. What the browser sends counts as use.
    async fn exchange(
        &self,
        browser: impl AsyncRead + AsyncWrite,
        sandbox: impl AsyncRead + AsyncWrite,
    ) {
        const PONG: u8 = 0xa;
        let (mut from_browser, mut to_browser) = tokio::io::split(browser);
        let (mut from_sandbox, mut to_sandbox) = tokio::io::split(sandbox);
        let up = async {
            let mut bytes = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = from_browser.read(&mut bytes).await {
                // A browser answers pings by itself.
                if bytes[0] & 0xf != PONG {
                    self.note().await;
                }
                if to_sandbox.write_all(&bytes[..n]).await.is_err() {
                    break;
                }
            }
            let _ = to_sandbox.shutdown().await;
        };
        let down = async {
            let _ = tokio::io::copy(&mut from_sandbox, &mut to_browser).await;
            let _ = to_browser.shutdown().await;
        };
        tokio::join!(up, down);
    }
}

fn local(port: u16) -> String {
    format!("localhost:{port}")
}

/// The request as the server in the sandbox would get it from a browser
/// beside it. Many development servers refuse every other name.
fn inward(request: Request, upgrading: bool, port: u16, origin: &str) -> Request {
    let (mut parts, body) = request.into_parts();
    let headers = &mut parts.headers;
    strip_dashboard_credentials(headers);
    without_cookie(headers, COOKIE);
    strip_hop_by_hop(headers, upgrading);
    let local = local(port);
    if let Ok(value) = HeaderValue::from_str(&local) {
        headers.insert(header::HOST, value);
    }
    for name in [header::ORIGIN, header::REFERER] {
        let changed = headers
            .get(&name)
            .and_then(|value| value.to_str().ok()?.strip_prefix(origin))
            .and_then(|rest| HeaderValue::from_str(&format!("http://{local}{rest}")).ok());
        if let Some(value) = changed {
            headers.insert(name, value);
        }
    }
    let path = parts.uri.path_and_query().cloned();
    parts.uri = path
        .unwrap_or(PathAndQuery::from_static("/"))
        .as_str()
        .parse()
        .unwrap_or_default();
    parts.version = Version::HTTP_11;
    Request::from_parts(parts, body)
}

/// Takes out of an answer what would reach beyond this page.
fn outward(headers: &mut HeaderMap, status: StatusCode, origin: &str, port: u16) {
    if status != StatusCode::SWITCHING_PROTOCOLS {
        strip_hop_by_hop(headers, false);
    }
    // Would lead the browser to another port of this server, or pin the name.
    headers.remove(HeaderName::from_static("alt-svc"));
    headers.remove(header::STRICT_TRANSPORT_SECURITY);
    let cookies: Vec<_> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|value| {
            let name = value.as_bytes().split(|b| *b == b'=').next();
            !name
                .unwrap_or_default()
                .trim_ascii()
                .eq_ignore_ascii_case(COOKIE.as_bytes())
        })
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for value in cookies {
        headers.append(header::SET_COOKIE, value);
    }
    // To itself by the only name it knows. Elsewhere the browser goes alone.
    let back = headers.get(header::LOCATION).and_then(|value| {
        let rest = value.to_str().ok()?.strip_prefix("http://")?;
        let rest = rest
            .strip_prefix(&local(port))
            .or_else(|| rest.strip_prefix(&format!("127.0.0.1:{port}")))
            .filter(|rest| rest.is_empty() || rest.starts_with(['/', '?']))?;
        HeaderValue::from_str(&format!("{origin}{rest}")).ok()
    });
    if let Some(value) = back {
        headers.insert(header::LOCATION, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_of_the_dashboard_goes_in_and_nothing_reaches_beyond_the_page() {
        const ORIGIN: &str = "https://tower-sbx-aaaaaaaa-5173.local";
        let request = axum::http::Request::builder()
            .uri(format!("{ORIGIN}/a?b=1"))
            .header(header::COOKIE, format!("a=1; {COOKIE}=secret"))
            .header(
                header::COOKIE,
                format!("{}=session; b=2", crate::auth::COOKIE),
            )
            .header(header::ORIGIN, ORIGIN)
            .body(Body::empty())
            .unwrap();
        let request = inward(request, false, 5173, ORIGIN);
        assert_eq!(request.uri(), "/a?b=1");
        assert_eq!(request.headers()[header::HOST], "localhost:5173");
        assert_eq!(request.headers()[header::ORIGIN], "http://localhost:5173");
        let cookies = request.headers().get_all(header::COOKIE);
        assert_eq!(cookies.iter().collect::<Vec<_>>(), ["a=1; b=2"]);

        let mut answer = HeaderMap::new();
        let told = [
            (header::SET_COOKIE, format!("{COOKIE}=mine; Path=/")),
            (header::SET_COOKIE, "a=2".into()),
            (HeaderName::from_static("alt-svc"), "h3=\":9443\"".into()),
            (header::LOCATION, "http://localhost:5173/login".into()),
        ];
        for (name, value) in told {
            answer.append(name, value.parse().unwrap());
        }
        outward(&mut answer, StatusCode::FOUND, ORIGIN, 5173);
        assert_eq!(answer.len(), 2);
        assert_eq!(answer[header::SET_COOKIE], "a=2");
        assert_eq!(answer[header::LOCATION], format!("{ORIGIN}/login"));
        let long = name(&"tower-".repeat(12), "aaaaaaaa", 65535);
        assert_eq!(long.split('.').next().unwrap().len(), 63);
    }
}
