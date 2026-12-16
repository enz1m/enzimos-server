//! The backup relay: Restic's REST backend on a Unix socket, forwarded to
//! the device's own repository on a paired server.
//!
//! The system backup service runs Restic without network access. It starts
//! this relay as an unprivileged user with the listening socket, the
//! server's certificate authority and the device identity as inherited
//! descriptors. The relay accepts only requests of Restic's REST protocol,
//! places them under `/api/v1/device/backups/REPOSITORY/`, and sends them
//! over TLS pinned to that authority with the device certificate.

use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::sync::Mutex;

use crate::client::{Client, Identity};

/// Restic's file kinds; `config` is a single file at the top.
const KINDS: [&str; 5] = ["data", "keys", "locks", "snapshots", "index"];
/// Request headers passed on; everything else is dropped.
const HEADERS: [&str; 4] = ["accept", "content-length", "content-type", "range"];
/// A PEM file read from a descriptor is at most this large.
const PEM_LIMIT: u64 = 64 * 1024;

/// Whether `name` is a repository name the server can have: a device id.
pub fn repository_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The server path for a Restic request, or `None` when it is not one of
/// Restic's REST requests.
pub fn upstream_path(
    repository: &str,
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Option<String> {
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let allowed = match (parts.as_slice(), query) {
        ([""], Some("create=true")) => *method == Method::POST,
        (["config"], None) => matches!(*method, Method::GET | Method::HEAD | Method::POST),
        ([kind, ""], None) => KINDS.contains(kind) && *method == Method::GET,
        ([kind, name], None) => {
            KINDS.contains(kind)
                && name.len() == 64
                && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && (matches!(*method, Method::GET | Method::HEAD | Method::POST)
                    // Restic removes only its own locks; the server refuses
                    // other deletes anyway.
                    || (*method == Method::DELETE && *kind == "locks"))
        }
        _ => false,
    };
    allowed.then(|| match query {
        Some(query) => format!("/api/v1/device/backups/{repository}{path}?{query}"),
        None => format!("/api/v1/device/backups/{repository}{path}"),
    })
}

/// Reads a PEM document from an inherited descriptor.
///
/// # Safety
/// `fd` must be an open descriptor this process owns and nothing else uses.
#[allow(unsafe_code, reason = "Takes over an inherited descriptor.")]
unsafe fn read_descriptor(fd: i32) -> Result<String, String> {
    // SAFETY: the caller hands over ownership of `fd`.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let mut text = String::new();
    file.take(PEM_LIMIT)
        .read_to_string(&mut text)
        .map_err(|e| format!("descriptor {fd}: {e}"))?;
    Ok(text)
}

type Body = BoxBody<Bytes, hyper::Error>;

fn refused(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Empty::new().map_err(|never| match never {}).boxed());
    *response.status_mut() = status;
    response
}

struct Upstream {
    client: Arc<Client>,
    repository: String,
    sender: Mutex<Option<SendRequest<Incoming>>>,
}

impl Upstream {
    async fn sender(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<SendRequest<Incoming>>>, String> {
        let mut slot = self.sender.lock().await;
        let usable = slot.as_ref().is_some_and(|s| !s.is_closed());
        if !usable {
            let tls = self.client.connect().await.map_err(|e| e.to_string())?;
            let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
                .await
                .map_err(|e| e.to_string())?;
            tokio::spawn(connection);
            *slot = Some(sender);
        }
        Ok(slot)
    }

    async fn forward(&self, request: Request<Incoming>) -> Response<Body> {
        let Some(path) = upstream_path(
            &self.repository,
            request.method(),
            request.uri().path(),
            request.uri().query(),
        ) else {
            return refused(StatusCode::FORBIDDEN);
        };
        let (parts, body) = request.into_parts();
        let mut builder = Request::builder()
            .method(parts.method)
            .uri(path)
            .header("host", self.client.authority());
        for name in HEADERS {
            for value in parts.headers.get_all(name) {
                builder = builder.header(name, value);
            }
        }
        let Ok(outgoing) = builder.body(body) else {
            return refused(StatusCode::BAD_REQUEST);
        };
        let mut slot = match self.sender().await {
            Ok(slot) => slot,
            Err(_) => return refused(StatusCode::BAD_GATEWAY),
        };
        let Some(sender) = slot.as_mut() else {
            return refused(StatusCode::BAD_GATEWAY);
        };
        if sender.ready().await.is_err() {
            *slot = None;
            return refused(StatusCode::BAD_GATEWAY);
        }
        match sender.send_request(outgoing).await {
            Ok(response) => response.map(BodyExt::boxed),
            Err(_) => {
                *slot = None;
                refused(StatusCode::BAD_GATEWAY)
            }
        }
    }
}

/// Runs the relay: `listener`, `ca` and `identity` are inherited descriptor
/// numbers. Refuses to run as root.
///
/// # Safety
/// The three descriptors must be open, owned by this process and used by
/// nothing else.
#[allow(unsafe_code, reason = "Takes over inherited descriptors.")]
pub async unsafe fn run(
    host: &str,
    port: u16,
    repository: &str,
    listener: i32,
    ca: i32,
    identity: i32,
) -> Result<(), String> {
    if rustix::process::geteuid().is_root() || rustix::process::getuid().is_root() {
        return Err("the backup relay does not run as root".into());
    }
    // The device key is in memory: no core dumps, no ptrace by other
    // processes of the same account.
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|e| format!("dumpable: {e}"))?;
    if !repository_name(repository) {
        return Err(format!("bad repository name {repository}"));
    }
    // SAFETY: the caller's contract covers all three descriptors.
    let (ca, identity, listener) = unsafe {
        (
            read_descriptor(ca)?,
            read_descriptor(identity)?,
            std::os::unix::net::UnixListener::from_raw_fd(listener),
        )
    };
    let identity = Identity {
        certificate: identity.clone(),
        key: identity,
    };
    let client = Client::pinned(host, port, &ca, Some(&identity)).map_err(|e| e.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("listener: {e}"))?;
    let listener =
        tokio::net::UnixListener::from_std(listener).map_err(|e| format!("listener: {e}"))?;
    let client = Arc::new(client);
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("accept: {e}"))?;
        let upstream = Arc::new(Upstream {
            client: client.clone(),
            repository: repository.to_owned(),
            sender: Mutex::new(None),
        });
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| {
                let upstream = upstream.clone();
                async move { Ok::<_, std::convert::Infallible>(upstream.forward(request).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_restic_requests_reach_the_server() {
        let r = "a1B2_c3-D4e5F6g7";
        let hex = "0".repeat(64);
        assert_eq!(
            upstream_path(r, &Method::POST, "/", Some("create=true")).as_deref(),
            Some("/api/v1/device/backups/a1B2_c3-D4e5F6g7/?create=true")
        );
        assert_eq!(
            upstream_path(r, &Method::GET, "/config", None).as_deref(),
            Some("/api/v1/device/backups/a1B2_c3-D4e5F6g7/config")
        );
        assert!(upstream_path(r, &Method::GET, "/snapshots/", None).is_some());
        assert!(upstream_path(r, &Method::DELETE, &format!("/locks/{hex}"), None).is_some());
        assert!(upstream_path(r, &Method::POST, &format!("/data/{hex}"), None).is_some());
        // Anything else is refused before it leaves the computer.
        for (method, path, query) in [
            (Method::GET, "/", None),
            (Method::POST, "/", Some("create=false")),
            (Method::GET, "/../other/config", None),
            (Method::GET, "/data/../../device", None),
            (Method::GET, "/secrets/", None),
            (Method::GET, "/data/ABC", None),
            (Method::PUT, "/config", None),
            (Method::GET, "/config", Some("x=1")),
            (Method::GET, "", None),
            (
                Method::DELETE,
                "/data/0000000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
            (
                Method::DELETE,
                "/snapshots/0000000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
        ] {
            assert!(
                upstream_path(r, &method, path, query).is_none(),
                "{method} {path} {query:?} was passed on"
            );
        }
    }

    #[test]
    fn repository_names_are_device_ids() {
        assert!(repository_name("a1B2_c3-D4e5F6g7"));
        assert!(!repository_name(""));
        assert!(!repository_name("../x"));
        assert!(!repository_name("a/b"));
        assert!(!repository_name(&"a".repeat(65)));
    }
}
