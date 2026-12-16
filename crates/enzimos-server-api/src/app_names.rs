//! Each installed app's own HTTPS name, `SERVER-APP.local`.
//!
//! The API announces the name on the home network over mDNS, serves it with
//! a certificate from the server's CA, and passes its requests, WebSockets
//! included, to the app's web port on loopback. Apps get their own origin,
//! separate from the dashboard's, so the dashboard's session cookie never
//! reaches them, and the dashboard's own security headers are not applied
//! to their pages.

use std::collections::HashMap;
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
use crate::serve::{Certificates, certified_key};

/// How often the installed apps are checked.
const REFRESH: Duration = Duration::from_secs(15);
const AVAHI: &str = "org.freedesktop.Avahi";
/// `AVAHI_PUBLISH_NO_REVERSE`: the addresses already have the server's own
/// reverse record.
const NO_REVERSE: u32 = 16;

/// App names and the loopback port behind each.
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
    pub fn port(&self, host: &str) -> Option<u16> {
        self.hosts
            .read()
            .expect("app names lock")
            .get(host)
            .copied()
    }

    /// Replaces the names, for tests.
    pub fn set(&self, hosts: HashMap<String, u16>) {
        *self.hosts.write().expect("app names lock") = hosts;
    }
}

/// The host part of an app's HTTPS address.
fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', ':']).next()?.to_ascii_lowercase();
    host.ends_with(".local").then_some(host)
}

/// Keeps names, certificates and mDNS records in step with the installed
/// apps.
pub fn spawn(state: AppState, certificates: Arc<Certificates>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(REFRESH);
        loop {
            interval.tick().await;
            refresh(&state, &certificates).await;
        }
    });
}

async fn refresh(state: &AppState, certificates: &Certificates) {
    let Ok(apps) = state.system.query("apps").await else {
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
    let names = &state.app_names;
    // Certificates for new names; the old ones stay in memory until the app goes.
    let mut issued = names.issued.lock().await;
    issued.retain(|name, _| hosts.contains_key(name));
    if let Some(pki) = state.pki.clone() {
        for name in hosts
            .keys()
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
    certificates.set_names(issued.clone());
    drop(issued);
    *names.hosts.write().expect("app names lock") = hosts.clone();
    if let Err(e) = announce(names, &hosts).await {
        tracing::warn!(%e, "app names not announced");
    }
}

/// Publishes each name for the server's addresses and withdraws names of
/// removed apps.
async fn announce(names: &AppNames, hosts: &HashMap<String, u16>) -> zbus::Result<()> {
    let addresses = crate::tls::Identity::current().addresses;
    let connection = names.bus.get_or_try_init(zbus::Connection::system).await?;
    let mut groups = names.groups.lock().await;
    let stale: Vec<String> = groups
        .iter()
        .filter(|(name, (_, published))| !hosts.contains_key(*name) || *published != addresses)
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
    for name in hosts.keys() {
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
            connection
                .call_method(
                    Some(AVAHI),
                    &path,
                    Some("org.freedesktop.Avahi.EntryGroup"),
                    "AddAddress",
                    &(
                        -1i32,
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

/// The requested host name without a port, lowercase.
fn requested_host(request: &Request) -> Option<String> {
    let host = request.uri().host().map(str::to_owned).or_else(|| {
        request
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .map(|h| {
                h.rsplit_once(':')
                    .filter(|(_, p)| p.parse::<u16>().is_ok())
                    .map_or(h, |(n, _)| n)
                    .to_owned()
            })
    })?;
    Some(host.to_ascii_lowercase())
}

/// Sends requests for an app's name to the app; everything else goes on to
/// the dashboard.
pub async fn route(State(state): State<AppState>, request: Request, next: Next) -> Response {
    match requested_host(&request).and_then(|host| state.app_names.port(&host)) {
        Some(port) => proxy(port, request).await,
        None => next.run(request).await,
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

fn strip_hop_by_hop(headers: &mut HeaderMap, upgrading: bool) {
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

async fn proxy(port: u16, mut request: Request) -> Response {
    let client = request
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip().to_string());
    let host = requested_host(&request).unwrap_or_default();
    let upgrading = request.headers().contains_key(header::UPGRADE);
    let client_upgrade = upgrading.then(|| hyper::upgrade::on(&mut request));
    let (mut parts, body) = request.into_parts();
    strip_hop_by_hop(&mut parts.headers, upgrading);
    parts.headers.insert(
        header::HOST,
        HeaderValue::from_str(&host).unwrap_or(HeaderValue::from_static("localhost")),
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
    if let Ok(value) = HeaderValue::from_str(&host) {
        parts
            .headers
            .insert(HeaderName::from_static("x-forwarded-host"), value);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_from_addresses() {
        assert_eq!(
            host_of("https://tower-jellyfin.local/web/").as_deref(),
            Some("tower-jellyfin.local")
        );
        assert_eq!(
            host_of("https://Tower-X.local").as_deref(),
            Some("tower-x.local")
        );
        assert_eq!(host_of("http://tower.local:8096"), None);
        assert_eq!(host_of("https://example.com"), None);
    }
}
