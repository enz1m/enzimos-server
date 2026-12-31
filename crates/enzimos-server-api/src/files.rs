//! The file browser: the shares the signed-in account may open, and their files. The root service
//! checks every request against the account's share access and opens the files; downloads and
//! uploads stream through the descriptor it hands over, with ranges for video.

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::AppState;
use crate::auth::{SignedIn, lease::Lease};
use crate::error::{Error, Result};
use crate::system::Call;
use enzimos_server_protocol::Role;

pub(crate) mod archive;
pub(crate) mod lent;
mod stored;

pub fn routes() -> Router<AppState> {
    let mut routes = Router::new()
        .route("/files", get(shares))
        .route("/files/search", get(search))
        .route("/files/{share}/list", get(list))
        .route("/files/{share}/snapshots", get(snapshots))
        .route("/files/{share}/download", get(download))
        .route(
            "/files/{share}/selection",
            post(archive::create_selection)
                .get(archive::selection)
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/files/{share}/archive", get(archive::download))
        .route(
            "/files/{share}/upload",
            post(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/files/{share}/{action}", post(change));
    for action in [
        "move", "copy", "delete", "trash", "erase", "purge", "undelete", "restore",
    ] {
        routes = routes.route(
            &format!("/files/{{share}}/{action}"),
            post(move |state, me, Path(share): Path<String>, body| {
                change(state, me, Path((share, action.to_owned())), body)
            })
            .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        );
    }
    routes
}

async fn files(state: &AppState, account: &str, action: &str, params: Value) -> Result<Value> {
    state
        .system
        .call(Call::Files {
            account: account.to_owned(),
            action: action.to_owned(),
            params,
        })
        .await
}

async fn shares(State(state): State<AppState>, me: SignedIn) -> Result<Json<Value>> {
    visible_shares(&state, &me).await.map(Json)
}

pub(crate) async fn visible_shares(state: &AppState, me: &SignedIn) -> Result<Value> {
    files(
        state,
        &me.account.name,
        "shares",
        json!({"uid":me.account.uid128}),
    )
    .await
}

#[derive(Deserialize)]
struct Where {
    #[serde(default)]
    path: String,
    #[serde(default)]
    snapshot: Option<String>,
    cursor: Option<String>,
    sort: Option<String>,
    #[serde(default)]
    down: bool,
    limit: Option<u32>,
    #[serde(default)]
    inline: bool,
    #[serde(default)]
    name: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
) -> Result<Json<Value>> {
    let params = json!({ "uid":me.account.uid128, "share": share, "path": at.path, "snapshot": at.snapshot, "cursor":at.cursor, "sort": at.sort, "down": at.down, "limit": at.limit });
    Ok(Json(files(&state, &me.account.name, "list", params).await?))
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    retry: bool,
    query: String,
    /// Only below `path` in this share.
    share: Option<String>,
    #[serde(default)]
    path: String,
    snapshot: Option<String>,
}

/// Stops what a search still reads once nobody waits for it.
struct Searching {
    state: AppState,
    account: String,
    id: String,
}

impl Drop for Searching {
    fn drop(&mut self) {
        let (state, account) = (self.state.clone(), std::mem::take(&mut self.account));
        let params = json!({ "id": self.id });
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { files(&state, &account, "search-stop", params).await });
        }
    }
}

/// One JSON line for each share as soon as it answers, so a sleeping disk only delays its own.
async fn search(
    State(state): State<AppState>,
    me: SignedIn,
    Query(wanted): Query<Search>,
) -> Result<Response> {
    let query = wanted.query.trim().to_owned();
    if query.is_empty() || query.len() > 255 {
        return Err(Error::bad_request("request-invalid", "query"));
    }
    let account = me.account.name.clone();
    let uid = me.account.uid128.clone();
    let retry = wanted.retry && wanted.share.is_some();
    let (names, path, snapshot) = match wanted.share {
        Some(share) => (vec![share], wanted.path, wanted.snapshot),
        None => {
            let shares = files(&state, &account, "shares", json!({ "uid": uid })).await?;
            let shares = shares.as_array().into_iter().flatten();
            let names = shares.filter_map(|s| Some(s["name"].as_str()?.to_owned()));
            (names.collect(), String::new(), None)
        }
    };
    let lease = Lease::new(&state, &me);
    let limit = if names.len() == 1 { 2000 } else { 200 };
    let searching = Searching {
        state: state.clone(),
        account: account.clone(),
        id: crate::random::token(),
    };
    let lines = futures_util::stream::iter(names)
        .map(move |share| {
            let params = json!({ "uid": uid, "share": share, "path": path, "snapshot": snapshot, "query": query, "limit": limit, "retry": retry, "id": searching.id });
            let (state, account) = (state.clone(), account.clone());
            async move {
                let line = files(&state, &account, "search", params)
                    .await
                    .unwrap_or_else(|_| json!({ "share": share, "entries": [], "unfinished": true }));
                Ok::<_, std::convert::Infallible>(format!("{line}\n").into())
            }
        })
        .buffer_unordered(16);
    let mut response = Response::new(Body::from_stream(lease.stream(lines)));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

async fn snapshots(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
) -> Result<Json<Value>> {
    let params = json!({ "uid":me.account.uid128, "share": share });
    Ok(Json(
        files(&state, &me.account.name, "snapshots", params).await?,
    ))
}

/// `mkdir`, `rename`, `move`, `copy`, `delete` and `restore`, with a JSON body.
async fn change(
    State(state): State<AppState>,
    me: SignedIn,
    Path((share, action)): Path<(String, String)>,
    Json(params): Json<Value>,
) -> Result<Json<Value>> {
    change_in_share(&state, &me, &share, &action, params)
        .await
        .map(Json)
}

pub(crate) async fn change_in_share(
    state: &AppState,
    me: &SignedIn,
    share: &str,
    action: &str,
    mut params: Value,
) -> Result<Value> {
    if ![
        "mkdir",
        "start-folder",
        "rename",
        "move",
        "copy",
        "delete",
        "trash",
        "deleted",
        "undelete",
        "purge",
        "erase",
        "restore",
        "restore-status",
        "restore-cancel",
    ]
    .contains(&action)
    {
        return Err(Error::bad_request("request-invalid", "unknown file action"));
    }
    if !params.is_object() {
        return Err(Error::bad_request("request-invalid", "a JSON object"));
    }
    params["share"] = json!(share);
    params["uid"] = json!(me.account.uid128);
    if matches!(action, "deleted" | "undelete" | "purge") {
        params["everyone"] = json!(me.account.role == Role::Admin);
    }
    let mut answer = files(state, &me.account.name, action, params).await?;
    if action == "deleted" {
        name_people(state, &mut answer).await?;
    }
    Ok(answer)
}

/// Turns the account IDs in a list of deleted files into names. An account
/// that no longer exists has an empty name.
async fn name_people(state: &AppState, answer: &mut Value) -> Result<()> {
    let accounts = state.store.run(|db| crate::store::accounts(db)).await?;
    for item in answer["items"].as_array_mut().into_iter().flatten() {
        if let Some(uid) = item.as_object_mut().and_then(|item| item.remove("uid")) {
            let account = accounts.iter().find(|a| uid == a.uid128.as_str());
            item["deletedBy"] = json!(account.map_or("", |a| &a.name));
        }
    }
    Ok(())
}

fn preview_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "txt" | "md" | "log" | "csv" | "json" | "toml" | "yaml" | "yml" | "ini" | "conf"
        | "srt" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

// SVG needs its MIME type for <img>, but direct navigation must download it.
fn file_disposition(shown: Option<&str>) -> &'static str {
    match shown {
        None | Some("image/svg+xml") => "attachment",
        Some(_) => "inline",
    }
}

/// `bytes=START-END` (one range), against a file of `size` bytes.
fn range(headers: &HeaderMap, size: u64) -> Option<(u64, u64)> {
    let spec = headers
        .get(header::RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (size.saturating_sub(n), size.checked_sub(1)?)
        }
        (s, "") => (s.parse().ok()?, size.checked_sub(1)?),
        (s, e) => (
            s.parse().ok()?,
            e.parse::<u64>().ok()?.min(size.checked_sub(1)?),
        ),
    };
    (start <= end && end < size).then_some((start, end))
}

/// RFC 6266 filename, for any name.
fn disposition(kind: &str, name: &str) -> HeaderValue {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    HeaderValue::from_str(&format!(
        "{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

async fn download(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
    headers: HeaderMap,
) -> Result<Response> {
    let params = json!({ "uid":me.account.uid128, "share": share, "path": at.path, "snapshot": at.snapshot });
    let (fd, details) = state
        .system
        .open_file(&me.account.name, "read", params)
        .await?;
    let size = details["size"].as_u64().unwrap_or(0);
    let name = details["name"].as_str().unwrap_or("file").to_owned();
    let file = tokio::fs::File::from_std(std::fs::File::from(fd));
    let mut file = lent::Lent::new(file, &details);
    let shown = at.inline.then(|| preview_type(&name)).flatten();
    let (status, start, length) = match range(&headers, size) {
        Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        None => (StatusCode::OK, 0, size),
    };
    if start > 0 {
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(Error::internal)?;
    }
    let lease = Lease::new(&state, &me);
    let mut response = Response::new(Body::from_stream(
        lease.stream(tokio_util::io::ReaderStream::new(file.take(length))),
    ));
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(shown.unwrap_or("application/octet-stream")),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if status == StatusCode::PARTIAL_CONTENT {
        let value = format!("bytes {start}-{}/{size}", start + length - 1);
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&value).map_err(Error::internal)?,
        );
    }
    h.insert(
        header::CONTENT_DISPOSITION,
        disposition(file_disposition(shown), &name),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

/// `POST /files/{share}/upload?path=FOLDER&name=NAME` with the file as the body. It is written
/// under a hidden name and named when complete; a name already taken gets a number.
async fn upload(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
    body: Body,
) -> Result<Json<Value>> {
    let name = at
        .name
        .ok_or_else(|| Error::bad_request("request-invalid", "name"))?;
    // Checked before any bytes arrive, so a bad name can't leave a hidden upload behind.
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.contains(['/', '\0'])
        || name.starts_with(".enzimos-upload-")
    {
        return Err(Error::bad_request("request-invalid", "not a file name"));
    }
    let account = me.account.name.clone();
    let place = json!({ "uid": me.account.uid128, "share": share, "path": at.path });
    let (fd, details) = state
        .system
        .open_file(&account, "upload", place.clone())
        .await?;
    let temp = details["temp"].as_str().unwrap_or_default().to_owned();
    let mut params = place;
    params["temp"] = json!(temp);
    // Discards the hidden file unless it is named: on a failed commit and
    // on a cancelled request (the browser went away mid-upload) too.
    let mut discard = params.clone();
    if let Some(details) = details.get("cleanup") {
        discard["cleanup"] = details.clone();
    }
    let mut cleanup = Discard {
        state: state.clone(),
        account: account.clone(),
        params: Some(discard),
    };
    let file = tokio::fs::File::from_std(std::fs::File::from(fd));
    let mut file = lent::Lent::new(file, &details);
    let lease = Lease::new(&state, &me);
    let body = Body::from_stream(lease.clone().stream(body.into_data_stream()));
    let recalled = file.recall();
    let closed = || {
        let message = details["pool"].as_str().map_or_else(
            || "The folder is no longer available.".into(),
            |pool| format!("{pool} isn't connected."),
        );
        Error::new(StatusCode::CONFLICT, "pool-unavailable", message)
    };
    let committed = tokio::select! {
        biased;
        _ = recalled.cancelled() => return Err(closed()),
        result = async {
            let written = write_upload(&mut file, body).await;
            lease.check().await?;
            if recalled.is_cancelled() {
                return Err(closed());
            }
            if let Err(e) = written {
                use std::io::ErrorKind::{QuotaExceeded, StorageFull};
                if e.raw_os_error() == Some(nix::libc::EIO) {
                    return Err(Error::new(
                        StatusCode::CONFLICT,
                        "upload-disk",
                        "The server couldn't save the file. Check the disk connection and try again.",
                    ));
                }
                let code = match e.kind() {
                    QuotaExceeded | StorageFull => "folder-full",
                    std::io::ErrorKind::TimedOut => "upload-stalled",
                    _ => "upload-failed",
                };
                return Err(Error::new(StatusCode::BAD_REQUEST, code, e.to_string()));
            }
            params["name"] = json!(name);
            files(&state, &account, "commit", params).await
        } => result?,
    };
    cleanup.params = None;
    Ok(Json(committed))
}

async fn write_upload(file: &mut lent::Lent<tokio::fs::File>, body: Body) -> std::io::Result<()> {
    let mut stream = body.into_data_stream();
    // Bound a silent browser connection without timing writes or a final sync.
    const NO_INPUT: std::time::Duration = std::time::Duration::from_secs(120);
    while let Some(chunk) = tokio::time::timeout(NO_INPUT, stream.next())
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "The upload stopped sending data",
            )
        })?
    {
        file.write_all(&chunk.map_err(std::io::Error::other)?)
            .await?;
    }
    // Tokio may defer the last write error until flush. sync_all alone can miss it.
    file.flush().await?;
    file.finish()?.sync_all().await
}

/// Removes an upload's hidden file when dropped, unless it was committed.
struct Discard {
    state: AppState,
    account: String,
    params: Option<Value>,
}

impl Drop for Discard {
    fn drop(&mut self) {
        if let Some(params) = self.params.take() {
            let (state, account) = (self.state.clone(), self.account.clone());
            tokio::spawn(async move {
                let _ = files(&state, &account, "discard", params).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn final_write_failure_stops_upload_before_commit() {
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .await
            .unwrap();
        let mut file = lent::Lent::new(file, &Value::Null);
        let error = write_upload(&mut file, Body::from("last chunk"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
    }

    #[test]
    fn only_inert_types_are_shown_inline() {
        assert_eq!(preview_type("Beach.JPG"), Some("image/jpeg"));
        assert_eq!(preview_type("film.mp4"), Some("video/mp4"));
        assert_eq!(preview_type("notes.txt"), Some("text/plain; charset=utf-8"));
        let svg = preview_type("logo.SVG");
        assert_eq!(svg, Some("image/svg+xml"));
        assert_eq!(file_disposition(svg), "attachment");
        for active in ["page.html", "doc.pdf", "x.htm", "x.xhtml", "noext"] {
            assert_eq!(preview_type(active), None, "{active}");
        }
    }
}
