use super::stored::Stored;
use super::*;
use crate::auth::lease::Lease;
use axum::body::Bytes;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::sync::{Arc, Mutex};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

// A slow download holds a blocking writer and the list of its files.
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

/// Names the files that couldn't be read, one on each line.
const NOT_INCLUDED: &str = "Not included";

/// Whether only this one file or folder is out of reach.
fn left_out(e: &Error) -> bool {
    matches!(
        e.code,
        "not-found" | "request-invalid" | "command-failed" | "disk-read-failed"
    )
}

impl Folder {
    fn params(&self, path: &str) -> Value {
        json!({"uid":self.uid, "share":self.share, "path":path, "snapshot":self.snapshot})
    }

    async fn page(&self, path: &str, cursor: Option<&str>) -> Result<Value> {
        let mut params = self.params(path);
        params["cursor"] = json!(cursor);
        params["borrow"] = json!(true);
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
        // The page names a selection, after the folder as it shows it.
        let name = match &names {
            Some(_) => HeaderValue::from_static("attachment"),
            None => {
                let name = zip_name(path.rsplit('/').next().unwrap_or_default());
                disposition("attachment", &format!("{name}.zip"))
            }
        };
        let permit = DOWNLOADS.try_acquire().map_err(|_| Error::too_many(5))?;
        let first = self.page(&path, None).await?;
        let held = lent::Lent::new((), &first);
        let recalled = held.recall();
        let (tx, rx) = mpsc::channel(4);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if self.write(&path, first, names, &recalled, &tx).is_err() {
                let _ = tx.blocking_send(Err(io::Error::other("Folder download interrupted")));
            }
        });
        let stream = futures_util::stream::unfold(Some((rx, held)), |state| async move {
            let (mut rx, held) = state?;
            let recalled = held.recall();
            tokio::select! {
                biased;
                _ = recalled.cancelled() => Some((Err(io::Error::other("Folder download interrupted")), None)),
                chunk = rx.recv() => chunk.map(|chunk| (chunk, Some((rx, held)))),
            }
        });
        let mut response = Response::new(Body::from_stream(stream));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        headers.insert(header::CONTENT_DISPOSITION, name);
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
        recalled: &CancellationToken,
        tx: &mpsc::Sender<io::Result<Bytes>>,
    ) -> io::Result<()> {
        let runtime = tokio::runtime::Handle::current();
        let out = BufWriter::with_capacity(
            128 * 1024,
            Sink {
                tx: tx.clone(),
                lease: self.lease.clone(),
            },
        );
        let mut zip = Stored::new(out, enzimos_server_system::timezone::current());
        let now = jiff::Timestamp::now().as_second();
        let top = root.rsplit('/').next().unwrap_or_default();
        let taken = |name: &str| match &names {
            Some(names) => names.iter().any(|n| n.eq_ignore_ascii_case(name)),
            None => top.eq_ignore_ascii_case(name),
        };
        let mut note = format!("{NOT_INCLUDED}.txt");
        let mut copy = 1;
        while taken(&note) {
            copy += 1;
            note = format!("{NOT_INCLUDED} ({copy}).txt");
        }
        let mut missing = Vec::new();
        let prefix = if names.is_some() {
            root.len() + usize::from(!root.is_empty())
        } else {
            root.rfind('/').map_or(0, |i| i + 1)
        };
        let below = |folder: &str, name: &str| match folder {
            "" => name.to_owned(),
            folder => format!("{folder}/{name}"),
        };
        let mut pending = vec![(root.to_owned(), now)];
        let mut first = Some(first);
        while let Some((folder, modified)) = pending.pop() {
            let selecting = folder == root && names.is_some();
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
                    None => match runtime.block_on(self.page(&folder, cursor.as_deref())) {
                        Ok(page) => page,
                        Err(e) if folder != root && left_out(&e) => {
                            missing.push(format!("{folder}/"));
                            break;
                        }
                        Err(e) => return Err(io::Error::other(e.code)),
                    },
                };
                if !selecting {
                    if cursor.is_none() {
                        zip.folder(&zip_name(&folder[prefix..]), modified)?;
                    }
                    let unread = page["unreadable"].as_array().into_iter().flatten();
                    let unread = unread.filter_map(Value::as_str);
                    missing.extend(unread.map(|name| below(&folder, name)));
                }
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
                    let path = below(&folder, name);
                    match item["kind"].as_str() {
                        Some("folder") => {
                            pending.push((path, item["modified"].as_i64().unwrap_or(now)));
                        }
                        Some("file") => {
                            let opened = runtime.block_on(self.state.system.open_file(
                                &self.account,
                                "read",
                                self.params(&path),
                            ));
                            let (fd, info) = match opened {
                                Ok(opened) => opened,
                                Err(e) if left_out(&e) => {
                                    missing.push(path);
                                    continue;
                                }
                                Err(e) => return Err(io::Error::other(e.code)),
                            };
                            let size = info["size"].as_u64().ok_or(io::ErrorKind::InvalidData)?;
                            let modified = info["modified"].as_i64().unwrap_or(now);
                            let file = lent::Lent::new(std::fs::File::from(fd), &info);
                            let closed = file.recall();
                            if !zip.file(zip_name(&path[prefix..]), modified, size, file)? {
                                if closed.is_cancelled() || recalled.is_cancelled() {
                                    return Err(io::Error::other("The folder was closed"));
                                }
                                missing.push(path);
                            }
                        }
                        Some("other") => continue,
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                }
                cursor = page["next"].as_str().map(str::to_owned);
                if cursor.is_none() || (selecting && names.as_ref().is_some_and(HashSet::is_empty))
                {
                    break;
                }
            }
        }
        missing.extend(names.into_iter().flatten().map(|name| below(root, &name)));
        if !missing.is_empty() {
            // Everything is missing once the share itself is closed or no longer theirs.
            runtime
                .block_on(self.page(root, None))
                .map_err(|e| io::Error::other(e.code))?;
            missing.sort_unstable();
            let mut list = String::new();
            for path in &missing {
                list.push_str(&zip_name(&path[prefix..]));
                list.push_str("\r\n");
            }
            zip.file(note, now, list.len() as u64, list.as_bytes())?;
        }
        zip.finish()
    }
}

const SELECTION_TTL_SECS: i64 = 60;
const MAX_SELECTION_TICKETS: usize = 256;
const MAX_TICKETS_PER_SESSION: usize = 4;
const MAX_TICKETS_PER_ACCOUNT: usize = 8;
const MAX_SELECTION_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// The part of the byte limit one account may use.
const ACCOUNT_SHARE: usize = 4;
const MAX_SELECTION_NAMES: usize = 100_000;

struct SelectionTicket {
    account: i64,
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

    fn insert(&mut self, now: i64, ticket: String, mut entry: SelectionTicket) -> Result<bool> {
        self.prune(now);
        let entry_bytes = ticket.len()
            + entry.share.len()
            + entry.path.len()
            + entry.snapshot.as_ref().map_or(0, |s| s.len())
            + entry.names_packed.len()
            + std::mem::size_of::<SelectionTicket>();
        entry.bytes = entry_bytes;

        // Room is only ever made from the caller's own older tickets.
        loop {
            let own = || self.entries.values().filter(|e| e.account == entry.account);
            let session_full = own().filter(|e| e.token_hash == entry.token_hash).count()
                >= MAX_TICKETS_PER_SESSION;
            let own_bytes: usize = own().map(|e| e.bytes).sum();
            if !session_full
                && own().count() < MAX_TICKETS_PER_ACCOUNT
                && own_bytes + entry_bytes <= self.max_total_bytes / ACCOUNT_SHARE
                && self.total_bytes + entry_bytes <= self.max_total_bytes
                && self.entries.len() < MAX_SELECTION_TICKETS
            {
                break;
            }
            let oldest = self
                .entries
                .iter()
                .filter(|(_, e)| {
                    e.account == entry.account
                        && (!session_full || e.token_hash == entry.token_hash)
                })
                .min_by_key(|(_, e)| (e.expires_at, e.seq))
                .map(|(key, _)| key.clone())
                .ok_or_else(|| Error::too_many(SELECTION_TTL_SECS as u64))?;
            self.remove_key(&oldest);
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

    fn take(
        &mut self,
        now: i64,
        ticket: &str,
        token_hash: &[u8; 32],
        share: &str,
    ) -> Option<SelectionTicket> {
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
                account: me.account.id,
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
    .ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "selection-expired",
            "Selection download expired",
        )
    })?;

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
    use std::{
        io::{Cursor, Read},
        sync::Arc,
    };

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
                    ("unsafe", None) => Ok(json!({"entries":[{"kind":"file","name":"../escape"}]})),
                    ("revoked", None) => Ok(json!({"entries":[{"kind":"file","name":"file"}]})),
                    ("changed", None) => Ok(json!({"entries":[
                        {"kind":"file","name":"missing"},
                        {"kind":"file","name":"damaged"},
                        {"kind":"other","name":"link"},
                        {"kind":"folder","name":"gone"},
                        {"kind":"file","name":"été.txt"}
                    ],"unreadable":["bad"]})),
                    ("changed/gone", None) => Err(crate::system::refusal("not-found: gone")),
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
                    return Err(crate::system::refusal("not-found: no such file or folder"));
                }
                if params["path"] == "revoked/file" {
                    return Err(Error::forbidden("access revoked"));
                }
                assert!(matches!(
                    params["path"].as_str(),
                    Some("changed/damaged" | "changed/été.txt")
                ));
                let size = if params["path"] == "changed/damaged" {
                    9
                } else {
                    7
                };
                let mut file = tempfile::tempfile().unwrap();
                file.write_all(b"holiday").unwrap();
                std::io::Seek::rewind(&mut file).unwrap();
                Ok((file.into(), json!({"size":size,"modified":1_700_000_000})))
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
    async fn downloads_require_safe_sibling_names_and_access() {
        assert_eq!(
            folder()
                .response("private".into())
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );
        for path in ["unsafe", "revoked"] {
            let response = folder().response(path.into()).await.unwrap();
            assert!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .is_err()
            );
        }
        {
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
    }

    #[tokio::test]
    async fn what_cannot_be_read_is_named_and_the_rest_arrives() {
        let picked = ["damaged", "été.txt", "Not included.txt"].map(str::to_owned);
        for (names, note, expected) in [
            (
                None,
                "Not included.txt",
                "changed/bad\r\nchanged/damaged\r\nchanged/gone/\r\nchanged/missing\r\n",
            ),
            (
                Some(HashSet::from(picked)),
                "Not included (2).txt",
                "Not included.txt\r\ndamaged\r\n",
            ),
        ] {
            let file = if names.is_some() { "" } else { "changed/" };
            let response = folder().stream("changed".into(), names).await.unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 4096).await;
            let mut zip = zip::ZipArchive::new(Cursor::new(bytes.unwrap())).unwrap();
            let mut read = |name: &str| {
                let mut file = zip.by_name(name).unwrap();
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                (text, file.extra_data())
            };
            assert_eq!(read(note).0, expected);
            let (text, extra) = read(&format!("{file}été.txt"));
            assert_eq!(text, "holiday");
            let date = 1_700_000_000_i32.to_le_bytes();
            assert!(extra.unwrap().ends_with(&date));
            assert_eq!(zip.len(), if file.is_empty() { 2 } else { 3 });
        }
    }

    #[tokio::test]
    async fn selection_tickets_are_single_use_scoped_and_limited() {
        selection_tickets_are_capped_per_session_and_account_without_evicting_others();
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
                format!("写真アルバム_東京旅行_思い出コレクション_高解像度アーカイブ_{i:04}.jpg")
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
        let body: Value =
            serde_json::from_slice(&setup.into_body().collect().await.unwrap().to_bytes()).unwrap();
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
        let minted: Value =
            serde_json::from_slice(&post.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let ticket = minted["ticket"].as_str().unwrap().to_owned();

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
        let ticket2 =
            serde_json::from_slice::<Value>(&post2.into_body().collect().await.unwrap().to_bytes())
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
        let ticket3 =
            serde_json::from_slice::<Value>(&post3.into_body().collect().await.unwrap().to_bytes())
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

    fn selection_tickets_are_capped_per_session_and_account_without_evicting_others() {
        let mut store = SelectionTickets::with_max_bytes(16 * 1024);
        let add = |store: &mut SelectionTickets, account: i64, session: u8, name: &str| {
            store.insert(
                100,
                name.into(),
                SelectionTicket {
                    account,
                    token_hash: [session; 32],
                    share: "photos".into(),
                    path: "".into(),
                    snapshot: None,
                    names_packed: "x".repeat(if account == 1 { 20 } else { 3000 }).into(),
                    expires_at: 160,
                    seq: 0,
                    bytes: 0,
                },
            )
        };
        add(&mut store, 2, 9, "other").unwrap();
        for (session, name) in (1..=3).flat_map(|s| (0..5).map(move |i| (s, format!("{s}-{i}")))) {
            add(&mut store, 1, session, &name).unwrap();
        }
        let mut left: Vec<_> = store.entries.keys().cloned().collect();
        left.sort();
        assert_eq!(
            left,
            [
                "2-1", "2-2", "2-3", "2-4", "3-1", "3-2", "3-3", "3-4", "other"
            ]
        );

        for session in 10..30 {
            add(&mut store, 3, session, &format!("big-{session}")).unwrap();
        }
        assert!(store.entries.contains_key("other"));
        assert!(store.entries.contains_key("3-4"));
        add(&mut store, 4, 40, "newcomer").unwrap();

        store.prune(160);
        assert_eq!((store.total_bytes, store.entries.len()), (0, 0));
    }
}
