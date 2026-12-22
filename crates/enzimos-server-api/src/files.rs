//! The file browser: the shares the signed-in account may open, and their
//! files. The root service checks every request against the account's share
//! access and opens the files; downloads and uploads stream through the
//! descriptor it hands over, with ranges for video.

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

pub(crate) mod archive;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/files", get(shares))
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
        .route("/files/{share}/{action}", post(change))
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
    Ok(Json(
        files(
            &state,
            &me.account.name,
            "shares",
            json!({"uid":me.account.uid128}),
        )
        .await?,
    ))
}

#[derive(Deserialize)]
struct Where {
    #[serde(default)]
    path: String,
    #[serde(default)]
    snapshot: Option<String>,
    cursor: Option<String>,
    /// Downloads: show it in the browser instead of saving it.
    #[serde(default)]
    inline: bool,
    /// Uploads: the new file's name.
    #[serde(default)]
    name: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
) -> Result<Json<Value>> {
    let params = json!({ "uid":me.account.uid128, "share": share, "path": at.path, "snapshot": at.snapshot, "cursor":at.cursor });
    Ok(Json(files(&state, &me.account.name, "list", params).await?))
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

/// `mkdir`, `rename`, `move`, `delete` and `restore`, with a JSON body.
async fn change(
    State(state): State<AppState>,
    me: SignedIn,
    Path((share, action)): Path<(String, String)>,
    Json(mut params): Json<Value>,
) -> Result<Json<Value>> {
    if ![
        "mkdir",
        "start-folder",
        "rename",
        "move",
        "delete",
        "restore",
        "restore-status",
        "restore-cancel",
    ]
    .contains(&action.as_str())
    {
        return Err(Error::bad_request("request-invalid", "unknown file action"));
    }
    if !params.is_object() {
        return Err(Error::bad_request("request-invalid", "a JSON object"));
    }
    params["share"] = json!(share);
    params["uid"] = json!(me.account.uid128);
    Ok(Json(
        files(&state, &me.account.name, &action, params).await?,
    ))
}

/// Types a browser may show from the dashboard's own origin: pictures,
/// video, sound and plain text. Anything that can run script (HTML, SVG,
/// PDF) is only ever downloaded.
fn preview_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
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
    let mut file = tokio::fs::File::from_std(std::fs::File::from(fd));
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
        disposition(
            if shown.is_some() {
                "inline"
            } else {
                "attachment"
            },
            &name,
        ),
    );
    // Whatever the file holds, it runs nothing in the dashboard's origin.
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

/// `POST /files/{share}/upload?path=FOLDER&name=NAME` with the file as the
/// body. It is written under a hidden name and named when complete; a name
/// already taken gets a number.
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
    // Checked before any bytes arrive, so a bad name can't leave a hidden
    // upload behind.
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
    let mut cleanup = Discard {
        state: state.clone(),
        account: account.clone(),
        params: Some(params.clone()),
    };
    let mut file = tokio::fs::File::from_std(std::fs::File::from(fd));
    let lease = Lease::new(&state, &me);
    let body = Body::from_stream(lease.clone().stream(body.into_data_stream()));
    let written = write_upload(&mut file, body).await;
    drop(file);
    lease.check().await?;
    if let Err(e) = written {
        return Err(Error::new(
            StatusCode::BAD_REQUEST,
            "upload-failed",
            e.to_string(),
        ));
    }
    params["name"] = json!(name);
    let committed = files(&state, &account, "commit", params).await?;
    cleanup.params = None;
    Ok(Json(committed))
}

async fn write_upload(file: &mut tokio::fs::File, body: Body) -> std::io::Result<()> {
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        file.write_all(&chunk.map_err(std::io::Error::other)?)
            .await?;
    }
    // Tokio may defer the last write error until flush. sync_all alone can miss it.
    file.flush().await?;
    file.sync_all().await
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
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .await
            .unwrap();
        let error = write_upload(&mut file, Body::from("last chunk"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
    }

    fn with_range(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_str(value).unwrap());
        h
    }

    #[test]
    fn ranges_for_video() {
        assert_eq!(range(&with_range("bytes=0-99"), 1000), Some((0, 99)));
        assert_eq!(range(&with_range("bytes=900-"), 1000), Some((900, 999)));
        assert_eq!(range(&with_range("bytes=-100"), 1000), Some((900, 999)));
        assert_eq!(range(&with_range("bytes=0-5000"), 1000), Some((0, 999)));
        assert_eq!(range(&with_range("bytes=1000-"), 1000), None);
        assert_eq!(range(&with_range("bytes=0-1,5-6"), 1000), None);
        assert_eq!(range(&HeaderMap::new(), 1000), None);
    }

    #[test]
    fn only_inert_types_are_shown_inline() {
        assert_eq!(preview_type("Beach.JPG"), Some("image/jpeg"));
        assert_eq!(preview_type("film.mp4"), Some("video/mp4"));
        assert_eq!(preview_type("notes.txt"), Some("text/plain; charset=utf-8"));
        for active in [
            "page.html",
            "logo.svg",
            "doc.pdf",
            "x.htm",
            "x.xhtml",
            "noext",
        ] {
            assert_eq!(preview_type(active), None, "{active}");
        }
    }

    #[test]
    fn file_names_survive_the_header() {
        let v = disposition("attachment", "Rapport été \"final\".pdf");
        let s = v.to_str().unwrap();
        assert!(s.starts_with("attachment; filename=\"Rapport _t_ _final_.pdf\""));
        assert!(s.contains("filename*=UTF-8''Rapport%20%C3%A9t%C3%A9%20%22final%22.pdf"));
    }
}
