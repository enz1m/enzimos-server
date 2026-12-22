use super::*;
use crate::auth::lease::Lease;
use axum::body::Bytes;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::io::{self, BufWriter, Read, Write};
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use zip::{ZipWriter, write::SimpleFileOptions};

// A slow download holds a blocking writer and the ZIP central directory.
static DOWNLOADS: Semaphore = Semaphore::const_new(4);

struct Sink {
    tx: mpsc::Sender<io::Result<Bytes>>,
    lease: Option<Arc<Lease>>,
}
impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.lease.as_ref().is_some_and(|lease| lease.ended()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.tx
            .blocking_send(Ok(Bytes::copy_from_slice(data)))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        if let Some(lease) = &self.lease {
            lease.flowed();
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Folder {
    state: AppState,
    account: String,
    uid: String,
    share: String,
    snapshot: Option<String>,
    lease: Option<Arc<Lease>>,
}

fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

// Escape the escape character too so different Linux names stay distinct.
fn zip_name(path: &str) -> String {
    let mut encoded = String::new();
    for c in path.chars() {
        if matches!(c, '%' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_ascii_control()
        {
            encoded.push_str(&format!("%{:02X}", c as u8));
        } else {
            encoded.push(c);
        }
    }
    encoded
}

impl Folder {
    fn params(&self, path: &str) -> Value {
        json!({"uid":self.uid, "share":self.share, "path":path, "snapshot":self.snapshot})
    }

    async fn page(&self, path: &str, cursor: Option<&str>) -> Result<Value> {
        let mut params = self.params(path);
        params["cursor"] = json!(cursor);
        files(&self.state, &self.account, "list", params).await
    }

    async fn response(self, path: String) -> Result<Response> {
        self.stream(path, None).await
    }

    async fn stream(self, path: String, names: Option<HashSet<String>>) -> Result<Response> {
        if let Some(selected) = &names
            && (selected.is_empty() || selected.iter().any(|name| !valid(name)))
        {
            return Err(Error::bad_request(
                "request-invalid",
                "Choose files or folders",
            ));
        }
        if !(path.is_empty() && names.is_some()) && !path.split('/').all(valid) {
            return Err(Error::bad_request("request-invalid", "Choose a folder"));
        }
        let name = if names.is_some() {
            "selection".to_owned()
        } else {
            zip_name(path.rsplit('/').next().unwrap_or_default())
        };
        let permit = DOWNLOADS.try_acquire().map_err(|_| Error::too_many(5))?;
        let first = self.page(&path, None).await?;
        let (tx, rx) = mpsc::channel(4);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if self.write(&path, first, names, &tx).is_err() {
                let _ = tx.blocking_send(Err(io::Error::other("Folder download interrupted")));
            }
        });
        let mut response = Response::new(Body::from_stream(ReceiverStream::new(rx)));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            disposition("attachment", &format!("{name}.zip")),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Ok(response)
    }

    fn write(
        &self,
        root: &str,
        first: Value,
        mut names: Option<HashSet<String>>,
        tx: &mpsc::Sender<io::Result<Bytes>>,
    ) -> io::Result<()> {
        let runtime = tokio::runtime::Handle::current();
        let mut out = BufWriter::with_capacity(
            128 * 1024,
            Sink {
                tx: tx.clone(),
                lease: self.lease.clone(),
            },
        );
        let mut zip = ZipWriter::new_stream(&mut out);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let prefix = if names.is_some() {
            root.len() + usize::from(!root.is_empty())
        } else {
            root.rfind('/').map_or(0, |i| i + 1)
        };
        let mut pending = vec![root.to_owned()];
        let mut first = Some(first);
        while let Some(folder) = pending.pop() {
            let selecting = folder == root && names.is_some();
            if !selecting {
                zip.add_directory(zip_name(&folder[prefix..]), options)?;
            }
            let mut cursor = None;
            loop {
                if tx.is_closed() {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                if self.lease.as_ref().is_some_and(|lease| lease.ended()) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                let page = match first.take() {
                    Some(page) => page,
                    None => runtime
                        .block_on(self.page(&folder, cursor.as_deref()))
                        .map_err(|e| io::Error::other(e.code))?,
                };
                for item in page["entries"]
                    .as_array()
                    .ok_or(io::ErrorKind::InvalidData)?
                {
                    let name = item["name"]
                        .as_str()
                        .filter(|n| valid(n))
                        .ok_or(io::ErrorKind::InvalidData)?;
                    // Only filter siblings at the selection root. Include every
                    // accessible descendant of a selected directory.
                    if selecting && !names.as_mut().is_some_and(|set| set.remove(name)) {
                        continue;
                    }
                    let path = if folder.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{folder}/{name}")
                    };
                    match item["kind"].as_str() {
                        Some("folder") => pending.push(path),
                        Some("file") => {
                            let (fd, info) = runtime
                                .block_on(self.state.system.open_file(
                                    &self.account,
                                    "read",
                                    self.params(&path),
                                ))
                                .map_err(|e| io::Error::other(e.code))?;
                            let size = info["size"].as_u64().ok_or(io::ErrorKind::InvalidData)?;
                            let mut opts = options.large_file(size >= u32::MAX as u64);
                            if let Some(time) = info["modified"].as_i64().and_then(|stamp| {
                                time::OffsetDateTime::from_unix_timestamp(stamp).ok()
                            }) && let Ok(date) = zip::DateTime::from_date_and_time(
                                time.year() as u16,
                                time.month() as u8,
                                time.day(),
                                time.hour(),
                                time.minute(),
                                time.second(),
                            ) {
                                opts = opts.last_modified_time(date);
                            }
                            zip.start_file(zip_name(&path[prefix..]), opts)?;
                            let mut file = std::fs::File::from(fd).take(size);
                            if io::copy(&mut file, &mut zip)? != size {
                                return Err(io::ErrorKind::UnexpectedEof.into());
                            }
                        }
                        Some("other") => continue,
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                }
                cursor = page["next"].as_str().map(str::to_owned);
                if selecting && names.as_ref().is_some_and(HashSet::is_empty) {
                    break;
                }
                if cursor.is_none() {
                    if selecting {
                        return Err(io::ErrorKind::NotFound.into());
                    }
                    break;
                }
            }
        }
        zip.finish()?;
        out.flush()
    }
}

const SELECTION_TTL_SECS: i64 = 60;
const MAX_SELECTION_TICKETS: usize = 256;
const MAX_TICKETS_PER_SESSION: usize = 4;
const MAX_SELECTION_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_SELECTION_NAMES: usize = 100_000;

struct SelectionTicket {
    token_hash: [u8; 32],
    share: Box<str>,
    path: Box<str>,
    snapshot: Option<Box<str>>,
    /// Deduplicated entry names packed into a single NUL-delimited buffer.
    names_packed: Box<str>,
    expires_at: i64,
    seq: u64,
    bytes: usize,
}

impl SelectionTicket {
    fn unpack_names(&self) -> HashSet<String> {
        self.names_packed.split('\0').map(str::to_owned).collect()
    }
}

pub(crate) struct SelectionTickets {
    entries: HashMap<String, SelectionTicket>,
    total_bytes: usize,
    next_seq: u64,
    max_total_bytes: usize,
    sweeper_running: bool,
}

impl Default for SelectionTickets {
    fn default() -> Self {
        Self::with_max_bytes(MAX_SELECTION_TOTAL_BYTES)
    }
}

impl SelectionTickets {
    fn with_max_bytes(max_total_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            next_seq: 0,
            max_total_bytes,
            sweeper_running: false,
        }
    }

    fn prune(&mut self, now: i64) {
        let mut removed_bytes = 0_usize;
        self.entries.retain(|_, entry| {
            if entry.expires_at > now {
                true
            } else {
                removed_bytes = removed_bytes.saturating_add(entry.bytes);
                false
            }
        });
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
    }

    fn remove_key(&mut self, key: &str) -> Option<SelectionTicket> {
        let removed = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        Some(removed)
    }

    fn oldest_for_session(&self, token_hash: &[u8; 32]) -> Option<String> {
        self.entries
            .iter()
            .filter(|(_, entry)| &entry.token_hash == token_hash)
            .min_by_key(|(_, entry)| (entry.expires_at, entry.seq))
            .map(|(k, _)| k.clone())
    }

    fn insert(&mut self, now: i64, ticket: String, mut entry: SelectionTicket) -> Result<bool> {
        self.prune(now);
        let entry_bytes = ticket.len()
            + entry.share.len()
            + entry.path.len()
            + entry.snapshot.as_ref().map_or(0, |s| s.len())
            + entry.names_packed.len()
            + std::mem::size_of::<SelectionTicket>();
        entry.bytes = entry_bytes;

        let mut session_count = self
            .entries
            .values()
            .filter(|e| e.token_hash == entry.token_hash)
            .count();
        while session_count >= MAX_TICKETS_PER_SESSION {
            if let Some(oldest) = self.oldest_for_session(&entry.token_hash) {
                self.remove_key(&oldest);
                session_count -= 1;
            } else {
                break;
            }
        }

        // If the global cap is full, only evict this caller's own older tickets;
        // never displace another session's tickets.
        while self.total_bytes.saturating_add(entry_bytes) > self.max_total_bytes
            || self.entries.len() >= MAX_SELECTION_TICKETS
        {
            if let Some(oldest) = self.oldest_for_session(&entry.token_hash) {
                self.remove_key(&oldest);
            } else {
                return Err(Error::too_many(SELECTION_TTL_SECS as u64));
            }
        }

        self.next_seq = self.next_seq.wrapping_add(1);
        entry.seq = self.next_seq;
        self.total_bytes = self.total_bytes.saturating_add(entry.bytes);
        self.entries.insert(ticket, entry);
        let spawn_sweeper = !self.sweeper_running;
        if spawn_sweeper {
            self.sweeper_running = true;
        }
        Ok(spawn_sweeper)
    }

    fn take(&mut self, now: i64, ticket: &str, token_hash: &[u8; 32], share: &str) -> Option<SelectionTicket> {
        self.prune(now);
        let matches = self
            .entries
            .get(ticket)
            .is_some_and(|e| &e.token_hash == token_hash && e.share.as_ref() == share);
        if matches {
            self.remove_key(ticket)
        } else {
            None
        }
    }
}

fn spawn_ticket_sweeper(tickets: &Arc<Mutex<SelectionTickets>>, clock: crate::Clock) {
    let weak = Arc::downgrade(tickets);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(SELECTION_TTL_SECS as u64)).await;
            let Some(store) = weak.upgrade() else {
                break;
            };
            let now = clock.now();
            let mut guard = store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.prune(now);
            if guard.entries.is_empty() {
                guard.sweeper_running = false;
                break;
            }
        }
    });
}

fn pack_names(names: Vec<String>) -> Box<str> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut total = 0_usize;
    let mut unique = Vec::with_capacity(names.len());
    for name in names {
        if seen.insert(name.clone()) {
            total += name.len() + 1;
            unique.push(name);
        }
    }
    let mut packed = String::with_capacity(total);
    for (idx, name) in unique.into_iter().enumerate() {
        if idx > 0 {
            packed.push('\0');
        }
        packed.push_str(&name);
    }
    packed.into_boxed_str()
}

#[derive(Deserialize)]
pub(super) struct SelectionBody {
    #[serde(default)]
    path: String,
    snapshot: Option<String>,
    names: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct SelectionQuery {
    ticket: String,
}

pub(super) async fn create_selection(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Json(body): Json<SelectionBody>,
) -> Result<Json<Value>> {
    if body.names.is_empty()
        || body.names.len() > MAX_SELECTION_NAMES
        || body.names.iter().any(|name| !valid(name))
    {
        return Err(Error::bad_request(
            "request-invalid",
            "Choose files or folders",
        ));
    }
    if !body.path.is_empty() && !body.path.split('/').all(valid) {
        return Err(Error::bad_request("request-invalid", "Choose a folder"));
    }
    let names_packed = pack_names(body.names);
    let now = state.now();
    let ticket = crate::random::token();
    let spawn_sweeper = {
        let mut tickets = state
            .selection_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tickets.insert(
            now,
            ticket.clone(),
            SelectionTicket {
                token_hash: me.token_hash,
                share: share.into_boxed_str(),
                path: body.path.into_boxed_str(),
                snapshot: body.snapshot.map(String::into_boxed_str),
                names_packed,
                expires_at: now + SELECTION_TTL_SECS,
                seq: 0,
                bytes: 0,
            },
        )?
    };
    if spawn_sweeper {
        spawn_ticket_sweeper(&state.selection_tickets, state.clock.clone());
    }
    Ok(Json(json!({ "ticket": ticket })))
}

pub(super) async fn selection(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<SelectionQuery>,
) -> Result<Response> {
    let now = state.now();
    let entry = {
        let mut tickets = state
            .selection_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tickets.take(now, &at.ticket, &me.token_hash, &share)
    }
    .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "selection-expired", "Selection download expired"))?;

    let names = entry.unpack_names();
    let lease = Lease::new(&state, &me);
    Folder {
        state,
        account: me.account.name,
        uid: me.account.uid128,
        share,
        snapshot: entry.snapshot.map(Into::into),
        lease: Some(lease),
    }
    .stream(entry.path.into(), Some(names))
    .await
}

pub(super) async fn download(
    State(state): State<AppState>,
    me: SignedIn,
    Path(share): Path<String>,
    Query(at): Query<Where>,
) -> Result<Response> {
    let lease = Lease::new(&state, &me);
    Folder {
        state,
        account: me.account.name,
        uid: me.account.uid128,
        share,
        snapshot: at.snapshot,
        lease: Some(lease),
    }
    .response(at.path)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{OpenedFuture, QueryFuture, SystemClient};
    use std::{io::Cursor, sync::Arc};

    struct Library;
    impl SystemClient for Library {
        fn call(&self, call: Call) -> QueryFuture<'_> {
            Box::pin(async move {
                let Call::Files {
                    account,
                    action,
                    params,
                } = call
                else {
                    panic!()
                };
                assert_eq!(action, "list");
                assert_eq!(account, "reader");
                assert_eq!(params["uid"], "uid");
                assert_eq!(params["share"], "photos");
                assert_eq!(params["snapshot"], "before");
                match (params["path"].as_str().unwrap(), params["cursor"].as_str()) {
                    ("", None) => Ok(
                        json!({"entries":[{"kind":"folder","name":"home"},{"kind":"file","name":"ignored"}],"next":"more"}),
                    ),
                    ("", Some("more")) => Ok(json!({"entries":[{"kind":"folder","name":"empty"}]})),
                    ("home", None) => Ok(json!({"entries":[{"kind":"folder","name":"trip"}]})),
                    ("empty", None) => Ok(json!({"entries":[]})),
                    ("home/trip", None) => {
                        Ok(json!({"entries":[{"kind":"folder","name":"empty"}],"next":"dempty"}))
                    }
                    ("home/trip", Some("dempty")) => {
                        Ok(json!({"entries":[{"kind":"file","name":"été.txt"}]}))
                    }
                    ("home/trip/empty", None) => Ok(json!({"entries":[]})),
                    ("a:b", None) => Ok(json!({"entries":[
                        {"kind":"other","name":"link"},
                        {"kind":"file","name":"x:y"},
                        {"kind":"file","name":"x%3Ay"},
                        {"kind":"file","name":"..\\escape"},
                        {"kind":"other","name":"pipe"}
                    ]})),
                    ("unsafe", None) => Ok(json!({"entries":[{"kind":"file","name":"../escape"}]})),
                    ("changed", None) => Ok(json!({"entries":[{"kind":"file","name":"missing"}]})),
                    _ => Err(Error::forbidden("no access")),
                }
            })
        }
        fn open_file<'a>(
            &'a self,
            account: &'a str,
            mode: &'a str,
            params: Value,
        ) -> OpenedFuture<'a> {
            Box::pin(async move {
                assert_eq!((account, mode), ("reader", "read"));
                assert_eq!(params["uid"], "uid");
                assert_eq!(params["share"], "photos");
                assert_eq!(params["snapshot"], "before");
                if params["path"] == "changed/missing" {
                    return Err(Error::forbidden("access revoked"));
                }
                assert!(matches!(
                    params["path"].as_str(),
                    Some("home/trip/été.txt" | "a:b/x:y" | "a:b/x%3Ay" | "a:b/..\\escape")
                ));
                let mut file = tempfile::tempfile().unwrap();
                file.write_all(b"holiday").unwrap();
                std::io::Seek::rewind(&mut file).unwrap();
                Ok((file.into(), json!({"size":7})))
            })
        }
    }

    fn folder() -> Folder {
        Folder {
            state: AppState::for_tests(None).0.with_system(Arc::new(Library)),
            account: "reader".into(),
            uid: "uid".into(),
            share: "photos".into(),
            snapshot: Some("before".into()),
            lease: None,
        }
    }

    #[tokio::test]
    async fn archive_keeps_snapshot_scope_across_pages_and_preserves_empty_folders() {
        let response = folder().response("home/trip".into()).await.unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
        assert!(
            response.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .contains("trip.zip")
        );
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 3);
        assert!(zip.by_name("trip/empty/").unwrap().is_dir());
        let mut text = String::new();
        zip.by_name("trip/été.txt")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "holiday");
    }

    #[tokio::test]
    async fn linux_names_stay_distinct_and_special_entries_are_skipped() {
        let response = folder().response("a:b".into()).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(
            zip.file_names()
                .map(|name| name.unwrap())
                .collect::<Vec<_>>(),
            [
                "a%3Ab/",
                "a%3Ab/x%3Ay",
                "a%3Ab/x%253Ay",
                "a%3Ab/..%5Cescape"
            ]
        );
    }

    #[tokio::test]
    async fn access_loss_and_unsafe_names_fail_the_download() {
        assert_eq!(
            folder()
                .response("private".into())
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );
        for path in ["unsafe", "changed"] {
            let response = folder().response(path.into()).await.unwrap();
            assert!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn selection_scopes_siblings_and_keeps_snapshot_descendants() {
        for (root, names, expected) in [
            (
                "",
                ["home", "empty"],
                vec![
                    "home/",
                    "home/trip/",
                    "home/trip/été.txt",
                    "home/trip/empty/",
                    "empty/",
                ],
            ),
            ("home/trip", ["empty", "été.txt"], vec!["empty/", "été.txt"]),
        ] {
            let response = folder()
                .stream(root.into(), Some(names.map(String::from).into()))
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            assert_eq!(zip.len(), expected.len());
            for name in expected {
                assert!(zip.index_for_name(name).is_some());
            }
        }
    }

    #[tokio::test]
    async fn selection_rejects_empty_or_non_sibling_names() {
        for names in [HashSet::new(), HashSet::from(["../private".to_owned()])] {
            assert_eq!(
                folder()
                    .stream(String::new(), Some(names))
                    .await
                    .unwrap_err()
                    .status,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn selection_ticket_handles_thousand_long_non_ascii_names_and_enforces_single_use_session_and_permissions() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use http_body_util::BodyExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tower::ServiceExt;

        struct BulkLibrary {
            names: Vec<String>,
            allow: Arc<AtomicBool>,
        }
        impl SystemClient for BulkLibrary {
            fn call(&self, call: Call) -> QueryFuture<'_> {
                Box::pin(async move {
                    let Call::Files { action, params, .. } = call else {
                        return Ok(json!({}));
                    };
                    if !self.allow.load(Ordering::SeqCst) {
                        return Err(Error::forbidden("No access to share"));
                    }
                    assert_eq!(action, "list");
                    assert_eq!(params["share"], "photos");
                    let entries: Vec<Value> = self
                        .names
                        .iter()
                        .map(|n| json!({"kind": "file", "name": n, "size": 3, "modified": 1700000000}))
                        .collect();
                    Ok(json!({ "entries": entries }))
                })
            }
            fn open_file<'a>(
                &'a self,
                _account: &'a str,
                _mode: &'a str,
                _params: Value,
            ) -> OpenedFuture<'a> {
                Box::pin(async move {
                    if !self.allow.load(Ordering::SeqCst) {
                        return Err(Error::forbidden("No access to share"));
                    }
                    let (r, mut w) = std::io::pipe().unwrap();
                    w.write_all(b"abc").unwrap();
                    drop(w);
                    Ok((
                        std::os::fd::OwnedFd::from(r),
                        json!({"size": 3, "modified": 1700000000}),
                    ))
                })
            }
        }

        let long_names: Vec<String> = (0..1000)
            .map(|i| {
                format!(
                    "写真アルバム_東京旅行_思い出コレクション_高解像度アーカイブ_{i:04}.jpg"
                )
            })
            .collect();
        let allow = Arc::new(AtomicBool::new(true));
        let (state, clock) = AppState::for_tests(None);
        let state = state.with_system(Arc::new(BulkLibrary {
            names: long_names.clone(),
            allow: allow.clone(),
        }));

        let setup = crate::router(state.clone())
            .oneshot(
                Request::post("/api/v1/setup")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"setupToken": "test-setup-code", "name": "anna", "password": "correct horse battery"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie1 = setup.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let body: Value = serde_json::from_slice(
            &setup.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap();
        let csrf1 = body["session"]["csrfToken"].as_str().unwrap().to_owned();

        let login2 = crate::router(state.clone())
            .oneshot(
                Request::post("/api/v1/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"name": "anna", "password": "correct horse battery"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie2 = login2.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();

        // POST 1,000 long non-ASCII names to mint a ticket.
        let post = crate::router(state.clone())
            .oneshot(
                Request::post("/api/v1/files/photos/selection")
                    .header(header::COOKIE, &cookie1)
                    .header("x-csrf-token", &csrf1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path": "", "names": long_names}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post.status(), StatusCode::OK);
        let minted: Value = serde_json::from_slice(
            &post.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap();
        let ticket = minted["ticket"].as_str().unwrap().to_owned();

        // Another session cannot redeem the ticket (and does not burn it).
        let wrong_session = crate::router(state.clone())
            .oneshot(
                Request::get(format!("/api/v1/files/photos/selection?ticket={ticket}"))
                    .header(header::COOKIE, &cookie2)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_session.status(), StatusCode::NOT_FOUND);

        // The minting session downloads all 1,000 files as a valid ZIP.
        let dl = crate::router(state.clone())
            .oneshot(
                Request::get(format!("/api/v1/files/photos/selection?ticket={ticket}"))
                    .header(header::COOKIE, &cookie1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dl.status(), StatusCode::OK);
        let bytes = dl.into_body().collect().await.unwrap().to_bytes();
        let archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
        assert_eq!(archive.len(), 1000);

        // Reusing the ticket fails (single-use).
        let replay = crate::router(state.clone())
            .oneshot(
                Request::get(format!("/api/v1/files/photos/selection?ticket={ticket}"))
                    .header(header::COOKIE, &cookie1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::NOT_FOUND);

        // Expired ticket fails.
        let post2 = crate::router(state.clone())
            .oneshot(
                Request::post("/api/v1/files/photos/selection")
                    .header(header::COOKIE, &cookie1)
                    .header("x-csrf-token", &csrf1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path": "", "names": [&long_names[0]]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ticket2 = serde_json::from_slice::<Value>(
            &post2.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_owned();
        clock.fetch_add(SELECTION_TTL_SECS + 1, Ordering::SeqCst);
        let expired = crate::router(state.clone())
            .oneshot(
                Request::get(format!("/api/v1/files/photos/selection?ticket={ticket2}"))
                    .header(header::COOKIE, &cookie1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(expired.status(), StatusCode::NOT_FOUND);

        // Download-time permission revocation is enforced.
        let post3 = crate::router(state.clone())
            .oneshot(
                Request::post("/api/v1/files/photos/selection")
                    .header(header::COOKIE, &cookie1)
                    .header("x-csrf-token", &csrf1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path": "", "names": [&long_names[0]]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ticket3 = serde_json::from_slice::<Value>(
            &post3.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_owned();
        allow.store(false, Ordering::SeqCst);
        let denied = crate::router(state.clone())
            .oneshot(
                Request::get(format!("/api/v1/files/photos/selection?ticket={ticket3}"))
                    .header(header::COOKIE, &cookie1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn selection_tickets_cap_per_session_and_bytes_without_evicting_others() {
        let user_a = [1_u8; 32];
        let user_b = [2_u8; 32];
        let mut store = SelectionTickets::with_max_bytes(1024);

        let make = |token_hash: [u8; 32], payload: &str, expires_at: i64| SelectionTicket {
            token_hash,
            share: "photos".into(),
            path: "".into(),
            snapshot: None,
            names_packed: payload.into(),
            expires_at,
            seq: 0,
            bytes: 0,
        };

        // Per-session cap replaces only that session's own oldest ticket.
        for i in 0..5 {
            store
                .insert(100, format!("a-{i}"), make(user_a, "x.jpg", 160))
                .unwrap();
        }
        assert!(store.take(100, "a-0", &user_a, "photos").is_none());
        assert!(store.take(100, "a-1", &user_a, "photos").is_some());
        assert!(store.take(100, "a-2", &user_a, "photos").is_some());
        assert!(store.take(100, "a-3", &user_a, "photos").is_some());
        assert!(store.take(100, "a-4", &user_a, "photos").is_some());
        assert_eq!(store.total_bytes, 0);

        // User B fills most of the global byte budget; User A's oversized request
        // gets 429 Too Many Requests and does NOT evict User B's ticket.
        let big = "a".repeat(600);
        store
            .insert(100, "b-1".into(), make(user_b, &big, 160))
            .unwrap();
        let err = store
            .insert(100, "a-big".into(), make(user_a, &big, 160))
            .unwrap_err();
        assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(
            store.take(100, "b-1", &user_b, "photos").is_some(),
            "another user's ticket must survive global byte pressure"
        );
        assert_eq!(store.total_bytes, 0);

        // Active pruning reclaims bytes once TTL passes.
        store
            .insert(100, "b-2".into(), make(user_b, &big, 160))
            .unwrap();
        assert!(store.total_bytes > 0);
        store.prune(160);
        assert_eq!(store.total_bytes, 0);
        assert!(store.entries.is_empty());
    }
}
