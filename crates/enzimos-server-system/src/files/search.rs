//! Finds files by name below one folder of a share, for the dashboard's search.

use std::collections::VecDeque;
use std::sync::{Arc, mpsc};

use unicode_normalization::UnicodeNormalization;

use super::*;

const TIME: Duration = Duration::from_secs(20);
const RESULTS: usize = 200;
/// When only one share is searched.
const MOST_RESULTS: usize = 2000;
const FOLDERS: usize = 100_000;
/// A disk that never answers keeps its searches, so only a few may start.
const RUNNING: usize = 4;

struct Search {
    account: String,
    id: String,
    share: String,
    mounts: Vec<String>,
    stop: Arc<AtomicBool>,
}

static SEARCHES: Mutex<Vec<Search>> = Mutex::new(Vec::new());

fn searches() -> std::sync::MutexGuard<'static, Vec<Search>> {
    SEARCHES.lock().unwrap_or_else(|e| e.into_inner())
}

/// `path` is about to be unmounted.
pub(crate) fn closing(path: &str) {
    for search in searches().iter() {
        if search.mounts.iter().any(|m| m == path) {
            search.stop.store(true, Relaxed);
        }
    }
}

/// Whoever asked no longer waits for the answer.
pub(super) fn stop(account: &str, id: &str) {
    for search in searches().iter() {
        if search.account == account && search.id == id {
            search.stop.store(true, Relaxed);
        }
    }
}

struct Running(Arc<AtomicBool>);

impl Running {
    /// A person's new search replaces the last one in the same share.
    fn begin(account: &str, share: &str, id: &str) -> Result<Self, Refusal> {
        let mut all = searches();
        let mut same = 0;
        for search in all.iter().filter(|s| s.share == share) {
            same += 1;
            if search.account == account {
                search.stop.store(true, Relaxed);
            }
        }
        if same >= RUNNING {
            return Err(refuse("server-busy", "This folder is still being searched"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        all.push(Search {
            account: account.to_owned(),
            id: id.to_owned(),
            share: share.to_owned(),
            mounts: Vec::new(),
            stop: stop.clone(),
        });
        Ok(Self(stop))
    }

    fn holds(&self, mounts: Vec<String>) {
        if let Some(search) = searches()
            .iter_mut()
            .find(|s| Arc::ptr_eq(&s.stop, &self.0))
        {
            search.mounts = mounts;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        searches().retain(|s| !Arc::ptr_eq(&s.stop, &self.0));
    }
}

fn plain(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

/// How a search ended.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Complete,
    Full,
    Stopped,
}

/// Answers in time even when the disk doesn't. The search then ends with what it had.
pub(super) fn handle(state: &StateFiles, account: &str, params: &Value) -> Result<Value, Refusal> {
    let words: Vec<String> = plain(param_str(params, "query")?)
        .split_whitespace()
        .map(Into::into)
        .collect();
    if words.is_empty() || words.iter().map(String::len).sum::<usize>() > 1024 {
        return Err(refuse("request-invalid", "nothing to search for"));
    }
    let id = params["id"].as_str().unwrap_or_default();
    let running = Running::begin(account, param_str(params, "share")?, id)?;
    let limit = params["limit"].as_u64().map_or(RESULTS, |n| n as usize);
    let limit = limit.clamp(1, MOST_RESULTS);
    let stop = running.0.clone();
    let found = Arc::new(Mutex::new(Vec::new()));
    let unread = Arc::new(AtomicUsize::new(0));
    let (done, ended) = mpsc::channel();
    std::thread::Builder::new()
        .name("file-search".into())
        .spawn({
            let (state, account, params) = (state.clone(), account.to_owned(), params.clone());
            let (found, unread) = (found.clone(), unread.clone());
            move || {
                let result = allowed(&state, &account, &params).and_then(|share| {
                    // Before anything in the pool is opened, so that closing it finds this search.
                    running.holds(share.mounts());
                    if running.0.load(Relaxed) {
                        return Ok(End::Stopped);
                    }
                    let p = enter(&state, share, &params, false)?;
                    let bin = has_recycle_bin(&p);
                    as_caller(&account, &p, || {
                        walk(&p, &words, bin, limit, &running.0, &found, &unread)
                    })
                });
                drop(running);
                let _ = done.send(result);
            }
        })
        .map_err(io)?;
    let wait = if params["retry"] == true {
        Duration::from_secs(90)
    } else {
        TIME
    };
    let end = match ended.recv_timeout(wait) {
        Ok(result) => result?,
        Err(_) => {
            stop.store(true, Relaxed);
            End::Stopped
        }
    };
    let entries = std::mem::take(&mut *found.lock().unwrap_or_else(|e| e.into_inner()));
    Ok(json!({
        "share": params["share"], "entries": entries, "unread": unread.load(Relaxed),
        "more": end == End::Full, "unfinished": end == End::Stopped,
    }))
}

/// Counts what a disk can't read, and the search goes on without it.
fn or_count<T>(seen: Result<Option<T>, Refusal>, unread: &AtomicUsize) -> Option<T> {
    seen.unwrap_or_else(|_| {
        unread.fetch_add(1, Relaxed);
        None
    })
}

/// Nearest folders first. Links are never followed.
fn walk(
    p: &Place,
    words: &[String],
    bin: bool,
    limit: usize,
    stop: &AtomicBool,
    found: &Mutex<Vec<Value>>,
    unread: &AtomicUsize,
) -> Result<End, Refusal> {
    let mut folders = VecDeque::from([p.path.clone()]);
    let mut end = End::Complete;
    let mut first = true;
    while let Some(folder) = folders.pop_front() {
        if stop.load(Relaxed) {
            return Ok(End::Stopped);
        }
        let flags = libc::O_DIRECTORY | libc::O_RDONLY;
        let dir = open_at(&p.root, &folder, flags, 0, nix::fcntl::ResolveFlag::empty());
        if let (true, Err(e)) = (first, &dir) {
            return Err(unlisted(*e));
        }
        first = false;
        let Some(dir) = or_count(seen(dir), unread) else {
            continue;
        };
        let raw = |e: rustix::io::Errno| nix::errno::Errno::from_raw(e.raw_os_error());
        let entries = rustix::fs::Dir::read_from(&dir).map_err(raw);
        let Some(entries) = or_count(seen(entries), unread) else {
            continue;
        };
        for entry in entries {
            if stop.load(Relaxed) {
                return Ok(End::Stopped);
            }
            let Some(entry) = or_count(seen(entry.map_err(raw)), unread) else {
                continue;
            };
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if internal(folder.is_empty(), name)
                || valid_name(name).is_err()
                || (bin && folder.is_empty() && name == RECYCLE)
            {
                continue;
            }
            let path = below(&folder, name);
            use rustix::fs::FileType;
            let is_folder = match entry.file_type() {
                FileType::Directory => true,
                FileType::Unknown => stat_at(&dir, name).is_ok_and(|st| is_dir(&st)),
                _ => false,
            };
            if is_folder {
                if folders.len() < FOLDERS {
                    folders.push_back(path.clone());
                } else {
                    end = End::Stopped;
                }
            }
            let plain = plain(name);
            if !words.iter().all(|word| plain.contains(word)) {
                continue;
            }
            let look = nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW;
            let item = match seen(nix::sys::stat::fstatat(&dir, name, look)) {
                Ok(Some(st)) => describe(p, &dir, &folder, name, &st),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            };
            let Some(mut item) = or_count(item, unread) else {
                continue;
            };
            item["path"] = json!(path);
            let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
            if found.len() == limit {
                return Ok(End::Full);
            }
            found.push(item);
        }
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_stays_inside_the_share_and_shows_what_the_listing_shows() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let share = dir.path().join("docs");
        for folder in ["trips/2026", ".snapshots/old", ".recycle/ben", "closed"] {
            std::fs::create_dir_all(share.join(folder)).unwrap();
        }
        std::fs::write(outside.path().join("holiday secret.txt"), "x").unwrap();
        for file in [
            "trips/2026/Holiday Plan.txt",
            "trips/Cafe\u{301} holiday.txt",
            ".snapshots/old/holiday.txt",
            ".recycle/ben/holiday.txt",
            "closed/holiday.txt",
            ".enzimos-upload-holiday",
            "other.txt",
        ] {
            std::fs::write(share.join(file), "x").unwrap();
        }
        std::os::unix::fs::symlink(outside.path(), share.join("holiday link")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let closed = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(share.join("closed"), closed).unwrap();

        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        state
            .update_durable(|d| {
                d.shares.push(
                    serde_json::from_value(json!({
                        "name": "docs", "path": share, "source": "pool/docs", "readOnly": false,
                        "access": [{ "user": "reader", "level": "read" }],
                    }))
                    .unwrap(),
                );
                Ok(())
            })
            .unwrap();
        let params = json!({ "share": "docs", "query": "holiday" });
        assert!(handle(&state, "stranger", &params).is_err());

        let p = place(&state, "reader", &params, false).unwrap();
        let search = |query: &str, stop: bool| {
            let words: Vec<String> = plain(query).split(' ').map(Into::into).collect();
            let found = Mutex::new(Vec::new());
            let end = walk(
                &p,
                &words,
                true,
                RESULTS,
                &AtomicBool::new(stop),
                &found,
                &AtomicUsize::new(0),
            )
            .unwrap();
            let found = found.into_inner().unwrap();
            let paths = found.iter().map(|e| e["path"].as_str().unwrap().to_owned());
            (paths.collect::<Vec<_>>(), end)
        };
        let (mut paths, end) = search("holiday", false);
        if nix::unistd::geteuid().is_root() {
            paths.retain(|p| !p.starts_with("closed/"));
        }
        assert_eq!(
            paths,
            [
                "trips/Cafe\u{301} holiday.txt",
                "trips/2026/Holiday Plan.txt"
            ]
        );
        assert_eq!(end, End::Complete);
        assert_eq!(search("plan HOLIDAY", false).0.len(), 1);
        assert_eq!(search("caf\u{e9}", false).0.len(), 1);
        assert_eq!(search("holiday", true), (vec![], End::Stopped));
    }
}
