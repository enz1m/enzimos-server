//! Restic's REST backend for paired devices, append-only.
//!
//! Each device has one repository in its own folder under the backups
//! location, a dataset the root service creates on a pool. The repository is
//! encrypted on the device; the server only stores files. A device can add
//! files and remove its own locks, but it cannot delete or overwrite anything
//! else, so a compromised computer cannot erase its history. Deleting old
//! backups (restic `forget --prune`) needs a cleanup window that an
//! administrator grants in the dashboard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::DeviceFeature;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_stream::StreamExt;

use crate::AppState;
use crate::devices::DeviceAuth;
use crate::error::{Error, Result};

/// Restic packs are 16 MiB by default and at most 128 MiB.
const UPLOAD_LIMIT: usize = 130 * 1024 * 1024;
/// The root service writes this file at the top of the backups dataset; its
/// absence means the dataset is not mounted, and nothing is written.
pub const MARKER: &str = ".enzimos-backups";
const KINDS: [&str; 5] = ["data", "keys", "locks", "snapshots", "index"];
const V2: &str = "application/vnd.x.restic.rest.v2";

/// Whether the server's backups folder is a file system of its own (the
/// dataset), not the folder underneath on the system disk. Other folders
/// (tests) count as they are.
fn mounted(root: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if root != Path::new("/srv/backups") {
        return true;
    }
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    matches!((dev(root), root.parent().and_then(dev)), (Some(a), Some(b)) if a != b)
}

/// Where repositories live, and how much each device uses.
#[derive(Default)]
pub struct Backups {
    pub root: Option<PathBuf>,
    usage: Mutex<HashMap<String, u64>>,
}

impl Backups {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            usage: Mutex::default(),
        }
    }

    /// The backups location, when the root service has prepared it.
    pub fn ready_root(&self) -> Option<&Path> {
        self.root
            .as_deref()
            .filter(|root| root.join(MARKER).is_file() && mounted(root))
    }

    fn repository(&self, device: &str) -> Result<PathBuf> {
        let root = self.ready_root().ok_or_else(|| {
            Error::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "backups-not-set-up",
                "an administrator has not chosen where backups are kept",
            )
        })?;
        Ok(root.join(device))
    }

    /// Bytes `device`'s repository uses, counted once and then kept up to date.
    pub fn used(&self, device: &str) -> u64 {
        if let Some(bytes) = self.usage.lock().expect("usage lock").get(device) {
            return *bytes;
        }
        let bytes = self
            .ready_root()
            .map(|root| folder_size(&root.join(device)))
            .unwrap_or(0);
        self.usage
            .lock()
            .expect("usage lock")
            .insert(device.to_owned(), bytes);
        bytes
    }

    fn add(&self, device: &str, delta: i64) {
        let current = self.used(device);
        self.usage
            .lock()
            .expect("usage lock")
            .insert(device.to_owned(), current.saturating_add_signed(delta));
    }
}

fn folder_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// The repository URL a device gives restic is
/// `rest:https://HOST/api/v1/device/backups/REPOSITORY/`; a device's own
/// repository has the device's id.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/device/backups/{repo}/", post(create))
        .route(
            "/device/backups/{repo}/config",
            get(get_file_config).head(head_config).post(save_config),
        )
        .route("/device/backups/{repo}/{kind}/", get(list))
        .route(
            "/device/backups/{repo}/{kind}/{name}",
            get(get_file).head(head_file).post(save).delete(delete),
        )
        .layer(DefaultBodyLimit::max(UPLOAD_LIMIT))
}

/// What a device may do in a repository.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Its own: add files, remove locks, delete during a cleanup window.
    Own,
    /// Another device's of the same account: read, and take locks to restore.
    Restore,
}

async fn open_repository(
    state: &AppState,
    auth: &DeviceAuth,
    repo: &str,
) -> Result<(PathBuf, Access)> {
    auth.require(DeviceFeature::Backups)?;
    if repo == auth.device.id {
        return Ok((state.backups.repository(repo)?, Access::Own));
    }
    let id = repo.to_owned();
    let row = state
        .store
        .run(move |conn| crate::store::repository(conn, &id))
        .await?;
    match row {
        Some(row) if row.account_id == auth.device.account_id => {
            Ok((state.backups.repository(repo)?, Access::Restore))
        }
        _ => Err(not_found()),
    }
}

fn writable(access: Access, kind: &str) -> Result<()> {
    if access == Access::Own || kind == "locks" {
        Ok(())
    } else {
        Err(Error::new(
            StatusCode::FORBIDDEN,
            "read-only",
            "another device's backups can only be read",
        ))
    }
}

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not-found", "no such file")
}

fn kind(kind: &str) -> Result<&'static str> {
    KINDS.into_iter().find(|k| *k == kind).ok_or_else(not_found)
}

/// Restic names files by the SHA-256 of their contents, in lowercase hex.
fn valid_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Data packs go in 256 subfolders, like restic's own local layout.
fn file_path(repo: &Path, kind: &str, name: &str) -> PathBuf {
    if kind == "data" {
        repo.join("data").join(&name[..2]).join(name)
    } else {
        repo.join(kind).join(name)
    }
}

#[derive(Deserialize)]
struct CreateQuery {
    #[serde(default)]
    create: bool,
}

async fn create(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath(repo_id): UrlPath<String>,
    Query(query): Query<CreateQuery>,
) -> Result<StatusCode> {
    let (repo, access) = open_repository(&state, &auth, &repo_id).await?;
    writable(access, "config")?;
    let row = crate::store::RepositoryRow {
        id: auth.device.id.clone(),
        account_id: auth.device.account_id,
        device_name: auth.device.name.clone(),
        created_at: state.now(),
    };
    state
        .store
        .run(move |conn| crate::store::ensure_repository(conn, &row))
        .await?;
    if !query.create {
        return Err(Error::bad_request("bad-request", "use ?create=true"));
    }
    let mut dirs: Vec<PathBuf> = KINDS.iter().map(|k| repo.join(k)).collect();
    dirs.extend((0..=255u8).map(|i| repo.join("data").join(format!("{i:02x}"))));
    tokio::task::spawn_blocking(move || {
        for dir in dirs {
            std::fs::create_dir_all(&dir)
                .map_err(|e| Error::internal(format_args!("{}: {e}", dir.display())))?;
        }
        Ok::<_, Error>(())
    })
    .await
    .map_err(Error::internal)??;
    Ok(StatusCode::OK)
}

async fn head_config(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath(repo_id): UrlPath<String>,
) -> Result<Response> {
    let (repo, _) = open_repository(&state, &auth, &repo_id).await?;
    head(&repo.join("config")).await
}

async fn get_file_config(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath(repo_id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Response> {
    let (repo, _) = open_repository(&state, &auth, &repo_id).await?;
    serve_file(&repo.join("config"), &headers).await
}

async fn save_config(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath(repo_id): UrlPath<String>,
    body: Body,
) -> Result<StatusCode> {
    let (repo, access) = open_repository(&state, &auth, &repo_id).await?;
    writable(access, "config")?;
    store(&state, &repo_id, &repo.join("config"), body, None).await
}

async fn list(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath((repo_id, kind_name)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let (repo, _) = open_repository(&state, &auth, &repo_id).await?;
    let kind = kind(&kind_name)?;
    let dir = repo.join(kind);
    let files = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        let mut visit = |dir: &Path| -> std::io::Result<()> {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let meta = entry.metadata()?;
                if meta.is_file() && valid_name(&name) {
                    files.push((name, meta.len()));
                }
            }
            Ok(())
        };
        if kind == "data" {
            for i in 0..=255u8 {
                let sub = dir.join(format!("{i:02x}"));
                if sub.is_dir() {
                    visit(&sub)?;
                }
            }
        } else if dir.is_dir() {
            visit(&dir)?;
        }
        Ok::<_, std::io::Error>(files)
    })
    .await
    .map_err(Error::internal)?
    .map_err(Error::internal)?;
    let v2 = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains(V2));
    let mut response = if v2 {
        Json(
            files
                .iter()
                .map(|(name, size)| json!({"name": name, "size": size}))
                .collect::<Vec<_>>(),
        )
        .into_response()
    } else {
        Json(
            files
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>(),
        )
        .into_response()
    };
    if v2 {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(V2));
    }
    Ok(response)
}

fn checked(repo: &Path, kind_name: &str, name: &str) -> Result<PathBuf> {
    let kind = kind(kind_name)?;
    if !valid_name(name) {
        return Err(not_found());
    }
    Ok(file_path(repo, kind, name))
}

async fn head_file(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath((repo_id, kind, name)): UrlPath<(String, String, String)>,
) -> Result<Response> {
    let (repo, _) = open_repository(&state, &auth, &repo_id).await?;
    head(&checked(&repo, &kind, &name)?).await
}

async fn get_file(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath((repo_id, kind, name)): UrlPath<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let (repo, _) = open_repository(&state, &auth, &repo_id).await?;
    serve_file(&checked(&repo, &kind, &name)?, &headers).await
}

async fn save(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath((repo_id, kind, name)): UrlPath<(String, String, String)>,
    body: Body,
) -> Result<StatusCode> {
    let (repo, access) = open_repository(&state, &auth, &repo_id).await?;
    writable(access, &kind)?;
    let path = checked(&repo, &kind, &name)?;
    store(&state, &repo_id, &path, body, Some(&name)).await
}

async fn delete(
    State(state): State<AppState>,
    auth: DeviceAuth,
    UrlPath((repo_id, kind_name, name)): UrlPath<(String, String, String)>,
) -> Result<StatusCode> {
    let (repo, access) = open_repository(&state, &auth, &repo_id).await?;
    writable(access, &kind_name)?;
    let path = checked(&repo, &kind_name, &name)?;
    if kind_name != "locks" && auth.device.cleanup_until <= state.now() {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "append-only",
            "deleting backups needs a cleanup window from an administrator",
        ));
    }
    let size = tokio::fs::metadata(&path)
        .await
        .map_err(|_| not_found())?
        .len();
    tokio::fs::remove_file(&path)
        .await
        .map_err(|_| not_found())?;
    state.backups.add(&repo_id, -(size as i64));
    Ok(StatusCode::OK)
}

async fn head(path: &Path) -> Result<Response> {
    let meta = tokio::fs::metadata(path).await.map_err(|_| not_found())?;
    if !meta.is_file() {
        return Err(not_found());
    }
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_LENGTH, meta.len().to_string()),
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        ],
    )
        .into_response())
}

/// Parses a single `bytes=start-end` range against a file of `size` bytes.
fn range(headers: &HeaderMap, size: u64) -> Option<std::result::Result<(u64, u64), ()>> {
    let value = headers.get(header::RANGE)?.to_str().ok()?;
    let spec = value.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return Some(Err(()));
    }
    let (start, end) = spec.split_once('-')?;
    let parsed = match (start.trim(), end.trim()) {
        ("", suffix) => suffix
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .map(|n| (size.saturating_sub(n), size - 1)),
        (start, "") => start
            .parse::<u64>()
            .ok()
            .map(|s| (s, size.saturating_sub(1))),
        (start, end) => match (start.parse::<u64>(), end.parse::<u64>()) {
            (Ok(s), Ok(e)) => Some((s, e.min(size.saturating_sub(1)))),
            _ => None,
        },
    };
    Some(match parsed {
        Some((s, e)) if s <= e && s < size => Ok((s, e)),
        _ => Err(()),
    })
}

async fn serve_file(path: &Path, headers: &HeaderMap) -> Result<Response> {
    let mut file = tokio::fs::File::open(path).await.map_err(|_| not_found())?;
    let size = file.metadata().await.map_err(Error::internal)?.len();
    let (status, start, length) = match range(headers, size) {
        None => (StatusCode::OK, 0, size),
        Some(Ok((s, e))) => (StatusCode::PARTIAL_CONTENT, s, e - s + 1),
        Some(Err(())) => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        }
    };
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(Error::internal)?;
    let stream = tokio_util::io::ReaderStream::new(file.take(length));
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if status == StatusCode::PARTIAL_CONTENT {
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", start + length - 1))
                .map_err(Error::internal)?,
        );
    }
    Ok(response)
}

/// Streams the upload into a temporary file, checks the device's quota and
/// that the name is the SHA-256 of the contents, then links it into place.
/// An existing file is never replaced.
async fn store(
    state: &AppState,
    repo_id: &str,
    path: &Path,
    body: Body,
    expected: Option<&str>,
) -> Result<StatusCode> {
    if tokio::fs::try_exists(path).await.unwrap_or(false) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "append-only",
            "backup files cannot be replaced",
        ));
    }
    let parent = path.parent().ok_or_else(not_found)?;
    if !tokio::fs::try_exists(parent).await.unwrap_or(false) {
        return Err(not_found());
    }
    let quota = state.device_quota(repo_id).await?;
    let used = state.backups.used(repo_id);
    let tmp = parent.join(format!(".upload-{}", crate::random::token()));
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .await
        .map_err(Error::internal)?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    let outcome: Result<()> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| Error::bad_request("bad-request", e.to_string()))?;
            written += chunk.len() as u64;
            if written > UPLOAD_LIMIT as u64 {
                return Err(Error::bad_request(
                    "too-large",
                    "backup files are at most 130 MiB",
                ));
            }
            if quota > 0 && used + written > quota {
                return Err(Error::new(
                    StatusCode::INSUFFICIENT_STORAGE,
                    "quota-exceeded",
                    "this device's backups are full",
                ));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(Error::internal)?;
        }
        file.sync_all().await.map_err(Error::internal)?;
        let digest: String = hasher
            .clone()
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if let Some(name) = expected
            && digest != name
        {
            return Err(Error::bad_request(
                "bad-checksum",
                "the contents do not match the file name",
            ));
        }
        // A hard link fails if the name exists, unlike rename.
        tokio::fs::hard_link(&tmp, path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::new(
                    StatusCode::FORBIDDEN,
                    "append-only",
                    "backup files cannot be replaced",
                )
            } else {
                Error::internal(e)
            }
        })?;
        Ok(())
    }
    .await;
    let _ = tokio::fs::remove_file(&tmp).await;
    outcome?;
    if let Ok(dir) = tokio::fs::File::open(parent).await {
        let _ = dir.sync_all().await;
    }
    state.backups.add(repo_id, written as i64);
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(range: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_str(range).unwrap());
        h
    }

    #[test]
    fn ranges() {
        assert_eq!(range(&HeaderMap::new(), 10), None);
        assert_eq!(range(&h("bytes=0-3"), 10), Some(Ok((0, 3))));
        assert_eq!(range(&h("bytes=4-"), 10), Some(Ok((4, 9))));
        assert_eq!(range(&h("bytes=-3"), 10), Some(Ok((7, 9))));
        assert_eq!(range(&h("bytes=5-100"), 10), Some(Ok((5, 9))));
        assert_eq!(range(&h("bytes=10-12"), 10), Some(Err(())));
        assert_eq!(range(&h("bytes=0-1,4-5"), 10), Some(Err(())));
    }

    #[test]
    fn names() {
        assert!(valid_name(&"a".repeat(64)));
        assert!(!valid_name(&"A".repeat(64)));
        assert!(!valid_name("../config"));
        let repo = Path::new("/r");
        let name = format!("ab{}", "c".repeat(62));
        assert_eq!(
            file_path(repo, "data", &name),
            Path::new("/r/data/ab").join(&name)
        );
        assert_eq!(
            file_path(repo, "index", &name),
            Path::new("/r/index").join(&name)
        );
    }
}
