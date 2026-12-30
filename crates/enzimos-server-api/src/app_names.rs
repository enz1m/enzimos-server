//! Each installed app's own HTTPS name, `SERVER-APP.local`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;
use tokio::sync::Mutex;
use zbus::OwnedObjectPath;

use crate::AppState;
use crate::serve::certified_key;

/// How often the installed apps are checked.
const REFRESH: Duration = Duration::from_secs(15);
const AVAHI: &str = "org.freedesktop.Avahi";
/// `AVAHI_PUBLISH_NO_REVERSE`: the addresses already have the server's own reverse record.
const NO_REVERSE: u32 = 16;

#[derive(Default)]
pub struct AppNames {
    hosts: RwLock<HashMap<String, u16>>,
    /// Published Avahi entry groups by name, with the addresses they carry.
    groups: Mutex<HashMap<String, (OwnedObjectPath, Vec<IpAddr>)>>,
    issued: Mutex<HashMap<String, Arc<rustls::sign::CertifiedKey>>>,
    /// Avahi keeps a client's records only while its connection lasts.
    bus: tokio::sync::OnceCell<zbus::Connection>,
}

impl AppNames {
    pub(crate) async fn published_hostname(&self) -> Option<String> {
        tokio::time::timeout(std::time::Duration::from_millis(300), async {
            let bus = self
                .bus
                .get_or_try_init(zbus::Connection::system)
                .await
                .ok()?;
            let reply = bus
                .call_method(
                    Some(AVAHI),
                    "/",
                    Some("org.freedesktop.Avahi.Server"),
                    "GetHostName",
                    &(),
                )
                .await
                .ok()?;
            reply.body().deserialize::<String>().ok()
        })
        .await
        .ok()
        .flatten()
    }

    pub fn port(&self, host: &str) -> Option<u16> {
        self.hosts
            .read()
            .expect("app names lock")
            .get(host)
            .copied()
    }

    pub fn set(&self, hosts: HashMap<String, u16>) {
        *self.hosts.write().expect("app names lock") = hosts;
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', ':']).next()?.to_ascii_lowercase();
    host.ends_with(".local").then_some(host)
}

/// Keeps names, certificates and mDNS records in step with the installed apps.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(REFRESH);
        loop {
            interval.tick().await;
            aliases(&state).await;
            refresh(&state).await;
        }
    });
}

async fn aliases(state: &AppState) {
    let (Some(pki), Some(certs)) = (&state.pki, &state.certificates) else {
        return;
    };
    let names = &state.alias_names;
    let Ok(guard) = crate::settings::RENAME.try_lock() else {
        return;
    };
    if !matches!(pki.pending_name(), Ok(None)) {
        return;
    }
    let mut history = pki.history();
    if history.is_empty() && names.groups.lock().await.is_empty() {
        return;
    }
    drop(guard);
    let before = history.clone();
    if let Ok(devices) = state
        .store
        .run(|conn| crate::store::devices(conn, None))
        .await
    {
        history.retain(|a| {
            a.at + 90 * 86400 > state.now()
                && devices
                    .iter()
                    .any(|d| !d.is_linked_server() && d.paired_at <= a.at)
        });
    }
    let mut hosts = HashSet::new();
    for a in &mut history {
        if a.collided || certs.alias(&a.host).is_none() {
            continue;
        }
        let group = names.groups.lock().await.get(&a.host).cloned();
        if let (Some((path, _)), Some(bus)) = (group, names.bus.get()) {
            let reply = bus
                .call_method(
                    Some(AVAHI),
                    &path,
                    Some("org.freedesktop.Avahi.EntryGroup"),
                    "GetState",
                    &(),
                )
                .await;
            // Avahi withdraws collided records immediately. Keep replay for IP pairings.
            if reply.is_err() {
                names.groups.lock().await.remove(&a.host);
            } else if reply.is_ok_and(|r| r.body().deserialize::<i32>().ok() == Some(3)) {
                a.collided = true;
                continue;
            }
        }
        hosts.insert(a.host.clone());
    }
    if history != before {
        let _guard = crate::settings::RENAME.lock().await;
        if !matches!(pki.pending_name(), Ok(None))
            || pki.history() != before
            || pki.save_history(&history).is_err()
        {
            return;
        }
        let _ = certs.renew_aliases(pki, &crate::tls::Identity::current());
    }
    if let Err(e) = announce(names, &hosts, true).await {
        tracing::warn!(%e,"previous server names not announced");
    }
}

async fn refresh(state: &AppState) {
    let Ok(apps) = crate::apps::query(state, "apps", serde_json::json!({"routesOnly":true})).await
    else {
        return;
    };
    let mut hosts = HashMap::new();
    for app in apps["installed"].as_array().into_iter().flatten() {
        if let (Some(host), Some(port)) = (
            app["webUrl"].as_str().and_then(host_of),
            app["webPort"].as_u64().and_then(|p| u16::try_from(p).ok()),
        ) {
            hosts.insert(host, port);
        }
    }
    *state.app_names.hosts.write().expect("app names lock") = hosts;
    publish(state).await;
}

/// Gives certificates to the names of apps and of pages in sandboxes, and announces them.
pub(crate) async fn publish(state: &AppState) {
    let names = &state.app_names;
    // Held to the end, so that two at once can't undo each other.
    let mut issued = names.issued.lock().await;
    let mut hosts = crate::sandbox_pages::names();
    hosts.extend(names.hosts.read().expect("app names lock").keys().cloned());
    // Certificates for new names; the old ones stay in memory until the app goes.
    issued.retain(|name, _| hosts.contains(name));
    if let Some(pki) = state.pki.clone() {
        for name in hosts
            .iter()
            .filter(|n| !issued.contains_key(*n))
            .cloned()
            .collect::<Vec<_>>()
        {
            let pki = pki.clone();
            let for_name = name.clone();
            let made = tokio::task::spawn_blocking(move || {
                let (chain, key) = pki.issue_names(&[for_name], time::OffsetDateTime::now_utc())?;
                certified_key(&chain, &key)
            })
            .await;
            match made {
                Ok(Ok(key)) => {
                    issued.insert(name, Arc::new(key));
                }
                Ok(Err(e)) => {
                    tracing::warn!(name, message = e.message, "no certificate for an app name")
                }
                Err(e) => tracing::warn!(name, %e, "no certificate for an app name"),
            }
        }
    }
    if let Some(certificates) = &state.certificates {
        certificates.set_names(issued.clone());
    }
    if let Err(e) = announce(names, &hosts, false).await {
        tracing::warn!(%e, "app names not announced");
    }
}

/// Waits until the home network knows `name`, but not for long.
pub(crate) async fn settled(state: &AppState, name: &str) {
    const ESTABLISHED: i32 = 2;
    let names = &state.app_names;
    let group = names.groups.lock().await.get(name).map(|g| g.0.clone());
    let (Some(group), Some(connection)) = (group, names.bus.get()) else {
        return;
    };
    for _ in 0..30 {
        let interface = Some("org.freedesktop.Avahi.EntryGroup");
        let asked = connection.call_method(Some(AVAHI), &group, interface, "GetState", &());
        match asked.await.map(|state| state.body().deserialize::<i32>()) {
            Ok(Ok(state)) if state != ESTABLISHED => {}
            _ => return,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Publishes each name for the server's addresses and withdraws names of removed apps.
async fn announce(names: &AppNames, hosts: &HashSet<String>, scoped: bool) -> zbus::Result<()> {
    let addresses = crate::tls::Identity::current().addresses;
    let interfaces = if scoped {
        if_addrs::get_if_addrs().unwrap_or_default()
    } else {
        vec![]
    };
    let connection = names.bus.get_or_try_init(zbus::Connection::system).await?;
    let mut groups = names.groups.lock().await;
    let stale: Vec<String> = groups
        .iter()
        .filter(|(name, (_, published))| !hosts.contains(*name) || *published != addresses)
        .map(|(name, _)| name.clone())
        .collect();
    for name in stale {
        if let Some((path, _)) = groups.remove(&name) {
            let _ = connection
                .call_method(
                    Some(AVAHI),
                    &path,
                    Some("org.freedesktop.Avahi.EntryGroup"),
                    "Free",
                    &(),
                )
                .await;
        }
    }
    for name in hosts {
        if groups.contains_key(name) || addresses.is_empty() {
            continue;
        }
        let path: OwnedObjectPath = connection
            .call_method(
                Some(AVAHI),
                "/",
                Some("org.freedesktop.Avahi.Server"),
                "EntryGroupNew",
                &(),
            )
            .await?
            .body()
            .deserialize()?;
        for address in &addresses {
            let index = interfaces
                .iter()
                .find(|i| i.ip() == *address)
                .and_then(|i| i.index)
                .map_or(-1, |i| i as i32);
            connection
                .call_method(
                    Some(AVAHI),
                    &path,
                    Some("org.freedesktop.Avahi.EntryGroup"),
                    "AddAddress",
                    &(
                        index,
                        -1i32,
                        NO_REVERSE,
                        name.as_str(),
                        address.to_string().as_str(),
                    ),
                )
                .await?;
        }
        connection
            .call_method(
                Some(AVAHI),
                &path,
                Some("org.freedesktop.Avahi.EntryGroup"),
                "Commit",
                &(),
            )
            .await?;
        groups.insert(name.clone(), (path, addresses.clone()));
    }
    Ok(())
}

pub(crate) fn authority(value: &axum::http::uri::Authority) -> Option<(String, u16)> {
    let host = value.host();
    let suffix = value.as_str().strip_prefix(host)?;
    let port = if suffix.is_empty() {
        443
    } else {
        suffix.strip_prefix(':')?.parse().ok()?
    };
    let name = if let Some(ip) = host.strip_prefix('[') {
        ip.strip_suffix(']')?
            .parse::<std::net::Ipv6Addr>()
            .ok()?
            .to_string()
    } else {
        host.to_ascii_lowercase()
    };
    (!name.is_empty()).then_some((name, port))
}

// HTTP/2 :authority and absolute request targets must agree with any Host.
fn requested_authority(request: &Request) -> Option<(String, u16)> {
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let header = match hosts.next() {
        Some(h) => Some(authority(&h.to_str().ok()?.parse().ok()?)?),
        None => None,
    };
    if hosts.next().is_some() {
        return None;
    }
    if let Some(uri) = request.uri().authority() {
        let target = authority(uri)?;
        if header.is_some_and(|h| h != target) {
            return None;
        }
        return Some(target);
    }
    header
}

/// Whether the request came by the name it asks for, from a private address.
fn at_home(host: &str, sni: Option<&str>, request: &Request) -> bool {
    let from = request
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>();
    Some(host) == sni && from.is_some_and(|c| crate::tls::is_private(c.0.ip().to_canonical()))
}

pub async fn route(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let refused = || {
        (
            StatusCode::MISDIRECTED_REQUEST,
            "This address is not available on this server.",
        )
            .into_response()
    };
    let Some((host, https_port)) = requested_authority(&request) else {
        // In-process callers may use a relative path without a transport.
        if request.uri().authority().is_none()
            && !request.headers().contains_key(header::HOST)
            && request
                .extensions()
                .get::<crate::serve::ServerName>()
                .is_none()
            && request
                .extensions()
                .get::<ConnectInfo<std::net::SocketAddr>>()
                .is_none()
            && state.certificates.is_none()
        {
            return next.run(request).await;
        }
        return refused();
    };
    let sni = request
        .extensions()
        .get::<crate::serve::ServerName>()
        .and_then(|s| s.0.as_deref());
    if let Some(certs) = state.certificates.as_deref() {
        if sni == Some(host.as_str())
            && host != "localhost"
            && request
                .extensions()
                .get::<crate::serve::PeerCertificate>()
                .is_some_and(|p| p.0.is_some())
            && certs.alias(&host).is_some()
        {
            if request.uri().path().starts_with("/api/v1/device") {
                return next.run(request).await;
            }
            return refused();
        }
        let route = |h: &str| crate::trusted::app_port(certs, h);
        let target = route(&host);
        if target.is_some() || sni.and_then(route).is_some() {
            if Some(host.as_str()) != sni
                || request
                    .extensions()
                    .get::<crate::serve::PeerCertificate>()
                    .is_some_and(|p| p.0.is_some())
            {
                return refused();
            }
            return match target.flatten() {
                Some(port) => proxy(port, &host, https_port, request).await,
                None => refused(),
            };
        }
    }
    if crate::sandbox_pages::has(&host) {
        let device = request
            .extensions()
            .get::<crate::serve::PeerCertificate>()
            .is_some_and(|p| p.0.is_some());
        if device || !at_home(&host, sni, &request) {
            return refused();
        }
        return crate::sandbox_pages::serve(&state, &host, request).await;
    }
    match state.app_names.port(&host) {
        Some(port) => {
            // A public client must not bypass app grants by requesting a LAN alias.
            if !at_home(&host, sni, &request) {
                return refused();
            }
            proxy(port, &host, https_port, request).await
        }
        None => {
            let dashboard = |name: &str| {
                state
                    .certificates
                    .as_ref()
                    .is_some_and(|c| c.dashboard_host(name))
                    || matches!(name, "localhost" | "127.0.0.1" | "::1")
                    || name.eq_ignore_ascii_case(&state.name())
                    || name.eq_ignore_ascii_case(&state.reach().0)
                    || is_local_interface_ip(name)
            };
            // Pinned clients can use localhost SNI with a configured public Host.
            if !dashboard(&host) || !sni.is_none_or(dashboard) {
                return refused();
            }
            next.run(request).await
        }
    }
}

const HOP_BY_HOP: [HeaderName; 7] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
];

pub(crate) fn strip_hop_by_hop(headers: &mut HeaderMap, upgrading: bool) {
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    if upgrading {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    } else {
        headers.remove(header::UPGRADE);
    }
}

fn bad_gateway() -> Response {
    (
        StatusCode::BAD_GATEWAY,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "This app is not answering. It may be starting or stopped; check it in the dashboard.",
    )
        .into_response()
}

pub(crate) fn strip_dashboard_credentials(headers: &mut HeaderMap) {
    headers.remove(enzimos_server_protocol::CSRF_HEADER);
    without_cookie(headers, crate::auth::COOKIE);
}

/// Leaves one field with all the others. HTTP/2 may bring each cookie in its
/// own, and what speaks only HTTP/1.1 doesn't expect that.
pub(crate) fn without_cookie(headers: &mut HeaderMap, cookie: &str) {
    let kept: Vec<&[u8]> = headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|field| field.as_bytes().split(|b| *b == b';'))
        .map(<[u8]>::trim_ascii)
        .filter(|pair| {
            let name = pair.split(|b| *b == b'=').next().unwrap_or_default();
            !pair.is_empty() && name.trim_ascii() != cookie.as_bytes()
        })
        .collect();
    let kept = HeaderValue::from_bytes(&kept.join(&b"; "[..]));
    headers.remove(header::COOKIE);
    if let Some(mut value) = kept.ok().filter(|kept| !kept.is_empty()) {
        value.set_sensitive(true);
        headers.insert(header::COOKIE, value);
    }
}

async fn proxy(port: u16, host: &str, https_port: u16, mut request: Request) -> Response {
    let client = request
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip().to_string());
    let upgrading = request.headers().contains_key(header::UPGRADE);
    let client_upgrade = upgrading.then(|| hyper::upgrade::on(&mut request));
    let (mut parts, body) = request.into_parts();
    strip_dashboard_credentials(&mut parts.headers);
    strip_hop_by_hop(&mut parts.headers, upgrading);
    let authority = if https_port == 443 {
        host.to_owned()
    } else {
        format!("{host}:{https_port}")
    };
    let Ok(value) = HeaderValue::from_str(&authority) else {
        return bad_gateway();
    };
    parts.headers.insert(header::HOST, value.clone());
    parts
        .headers
        .insert(HeaderName::from_static("x-forwarded-host"), value);
    parts.headers.insert(
        HeaderName::from_static("x-forwarded-port"),
        https_port.into(),
    );
    if let Some(client) = client.and_then(|c| HeaderValue::from_str(&c).ok()) {
        parts
            .headers
            .insert(HeaderName::from_static("x-forwarded-for"), client);
    }
    parts.headers.insert(
        HeaderName::from_static("x-forwarded-proto"),
        HeaderValue::from_static("https"),
    );
    let path = parts
        .uri
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    let Ok(uri) = path.parse() else {
        return bad_gateway();
    };
    parts.uri = uri;
    parts.version = axum::http::Version::HTTP_11;
    let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
        return bad_gateway();
    };
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    else {
        return bad_gateway();
    };
    tokio::spawn(connection.with_upgrades());
    let Ok(mut response) = sender.send_request(Request::from_parts(parts, body)).await else {
        return bad_gateway();
    };
    if response.status() == StatusCode::SWITCHING_PROTOCOLS
        && let Some(client_upgrade) = client_upgrade
    {
        let app_upgrade = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            if let (Ok(client), Ok(app)) = (client_upgrade.await, app_upgrade.await) {
                let mut client = TokioIo::new(client);
                let mut app = TokioIo::new(app);
                let _ = tokio::io::copy_bidirectional(&mut client, &mut app).await;
            }
        });
    }
    let (mut parts, body) = response.into_parts();
    if parts.status != StatusCode::SWITCHING_PROTOCOLS {
        strip_hop_by_hop(&mut parts.headers, false);
    }
    Response::from_parts(parts, Body::new(body))
}

const INTERFACE_CACHE_TTL: Duration = Duration::from_secs(5);
const INTERFACE_MISS_REFRESH: Duration = Duration::from_secs(1);

fn collect_interface_ips(
    interfaces: impl IntoIterator<Item = (String, IpAddr)>,
) -> std::collections::HashSet<IpAddr> {
    interfaces
        .into_iter()
        .filter(|(name, ip)| !crate::tls::is_virtual_bridge(name) && !ip.is_unspecified())
        .map(|(_, ip)| ip.to_canonical())
        .collect()
}

fn current_interface_ips() -> std::collections::HashSet<IpAddr> {
    collect_interface_ips(
        if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .map(|i| {
                let ip = i.ip();
                (i.name, ip)
            }),
    )
}

fn parse_host_ip(host: &str) -> Option<IpAddr> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// Returns whether `host` is an IP address currently assigned to any non-virtual
/// local network interface, refreshing automatically when addresses change.
pub(crate) fn is_local_interface_ip(host: &str) -> bool {
    let Some(ip) = parse_host_ip(host) else {
        return false;
    };
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<(std::time::Instant, std::collections::HashSet<IpAddr>)>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        std::sync::Mutex::new((std::time::Instant::now(), current_interface_ips()))
    });
    let mut guard = cache.lock().expect("interface ip cache lock");
    let age = guard.0.elapsed();
    if age < INTERFACE_CACHE_TTL && guard.1.contains(&ip) {
        return true;
    }
    if age >= INTERFACE_MISS_REFRESH {
        guard.1 = current_interface_ips();
        guard.0 = std::time::Instant::now();
    }
    guard.1.contains(&ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorities_must_be_unambiguous_and_local() {
        let request = |hosts: &[&str]| {
            let mut builder = axum::http::Request::builder().uri("https://demo1.local/");
            for h in hosts {
                builder = builder.header(header::HOST, *h);
            }
            requested_authority(&builder.body(Body::empty()).unwrap())
        };
        assert_eq!(request(&[]), Some(("demo1.local".into(), 443)));
        assert_eq!(
            request(&["Demo1.local:443"]),
            Some(("demo1.local".into(), 443))
        );
        for bad in [
            "elsewhere.local",
            "demo1.local:444",
            "demo1.local:bad",
            "user@demo1.local",
        ] {
            assert_eq!(request(&[bad]), None);
        }
        assert_eq!(request(&["demo1.local", "demo1.local"]), None);
        {
            assert!(is_local_interface_ip("127.0.0.1"));
            assert!(!is_local_interface_ip("203.0.113.99"));
            assert!(!is_local_interface_ip("evil.example.com"));
            assert_eq!(
                parse_host_ip("[fd00::77]"),
                Some("fd00::77".parse().unwrap())
            );
        }
    }
}
