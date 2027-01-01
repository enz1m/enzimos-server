mod journal;
pub(super) mod merge;
pub(super) mod smart;

use super::*;
pub use journal::recover_staged_restores;
pub(crate) use journal::retry_staged_restores;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use std::time::{Duration, Instant};

// Samba manages DOS flags and inherited permissions. Mergerfs exposes
// controls in the user namespace. Neither belongs to the new inode.
fn attributes(file: &impl std::os::fd::AsFd) -> Result<Vec<Vec<u8>>, Refusal> {
    let mut names = vec![0; 65536];
    let len = match rustix::fs::flistxattr(file, &mut names[..]) {
        Ok(n) => n,
        Err(rustix::io::Errno::NOTSUP) => return Ok(Vec::new()),
        Err(e) => return Err(io(e.into())),
    };
    let mut streams: Vec<_> = names[..len]
        .split(|b| *b == 0)
        .filter(|name| {
            name.starts_with(b"user.")
                && !name.starts_with(b"user.mergerfs.")
                && !matches!(*name, b"user.DOSATTRIB" | b"user.SAMBA_PAI" | b"user.NTACL")
        })
        .map(<[u8]>::to_vec)
        .collect();
    streams.sort_unstable();
    Ok(streams)
}

fn attribute(file: &impl std::os::fd::AsFd, name: &[u8]) -> Result<Vec<u8>, Refusal> {
    let mut value = vec![0; 65536];
    let n = rustix::fs::fgetxattr(file, name, &mut value[..]).map_err(|e| io(e.into()))?;
    value.truncate(n);
    Ok(value)
}

// A nested mount is outside both the source snapshot and the safety copy.
pub(super) fn open_beneath(
    dir: &OwnedFd,
    path: &str,
    flags: i32,
    mode: u32,
) -> Result<OwnedFd, Refusal> {
    open_relative(
        dir,
        path,
        flags,
        mode,
        nix::fcntl::ResolveFlag::RESOLVE_NO_XDEV,
    )
}

const MAX_ENTRIES: u64 = 5_000_000;
const RESERVE: u64 = 64 * 1024 * 1024;

fn fits(free: u64, size: u64) -> bool {
    free.checked_sub(size).is_some_and(|left| left >= RESERVE)
}

/// The folders above an entry, as far as the live share still has them.
pub(super) struct Way {
    pub(super) parent: OwnedFd,
    existing: String,
    /// Outermost first, each with its earlier version.
    pub(super) missing: Vec<(String, OwnedFd)>,
    pub(super) source: OwnedFd,
}

impl Way {
    pub(super) fn new(live: &OwnedFd, snapshot: &OwnedFd, path: &str) -> Result<Self, Refusal> {
        const DIR: i32 = libc::O_DIRECTORY | libc::O_RDONLY;
        let mut parent = open_beneath(live, "", DIR, 0)?;
        let mut source = open_beneath(snapshot, "", DIR, 0)?;
        let mut existing = Vec::new();
        let mut missing = Vec::new();
        for part in components(path)? {
            source = open_beneath(&source, part, DIR, 0)?;
            if missing.is_empty() {
                match open_beneath(&parent, part, DIR, 0) {
                    Ok(dir) => {
                        parent = dir;
                        existing.push(part);
                        continue;
                    }
                    Err(Refusal("not-found", _)) => (),
                    Err(e) => return Err(e),
                }
            }
            missing.push((part.to_owned(), source.try_clone().map_err(io)?));
        }
        if missing.len() > 128 {
            return Err(refuse("request-invalid", "folder nesting too deep"));
        }
        Ok(Self {
            parent,
            existing: existing.join("/"),
            missing,
            source,
        })
    }
}

#[derive(Default)]
pub(super) struct Job {
    copy_from: Option<(String, String)>,
    merge: Option<String>,
    scope: String,
    safety: Mutex<String>,
    review: Mutex<Option<merge::Review>>,
    id: String,
    uid: String,
    source: String,
    snapshot: String,
    pub(super) paths: Vec<String>,
    cancelled: Arc<AtomicBool>,
    entries: AtomicU64,
    bytes: AtomicU64,
    files: AtomicU64,
    omitted: Mutex<Vec<String>>,
    metadata: Mutex<Vec<String>>,
    /// Folders this restore made and may take back while they are unfinished.
    made: Mutex<std::collections::BTreeSet<Id>>,
    journal: Option<journal::Journal>,
    result: Mutex<Option<(Instant, Result<Value, Refusal>)>>,
}

impl Job {
    pub(super) fn copying(&self) -> bool {
        self.copy_from.is_some()
    }

    /// What a copied entry is called. Beside its original it gets a free name.
    pub(super) fn copy_name(
        &self,
        dir: &OwnedFd,
        folder: &str,
        path: &str,
    ) -> Result<String, Refusal> {
        let (parent, name) = parent_and_name(path)?;
        let same = self
            .copy_from
            .as_ref()
            .is_some_and(|(_, source)| *source == self.source);
        if same && parent == folder {
            free_name(dir, &name)
        } else {
            Ok(name)
        }
    }

    pub(super) fn omit(&self, name: &str) {
        Self::report_skip(&self.omitted, name);
    }

    fn report_skip(list: &Mutex<Vec<String>>, name: &str) {
        let mut names = list.lock().unwrap();
        match names.len() {
            0..100 => names.push(name.to_owned()),
            100 => names.push("…".into()),
            _ => {}
        }
    }

    pub(super) fn access(
        &self,
        source: &impl std::os::fd::AsFd,
        dest: &New,
        mode: u32,
        name: &str,
    ) -> Result<(), Refusal> {
        let mut missing = false;
        for key in attributes(source)? {
            let value = attribute(source, &key)?;
            match rustix::fs::fsetxattr(
                &dest.0,
                key.as_slice(),
                &value,
                rustix::fs::XattrFlags::CREATE,
            ) {
                Ok(()) => (),
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        libc::ENOTSUP
                            | libc::ENOSPC
                            | libc::E2BIG
                            | libc::ERANGE
                            | libc::EDQUOT
                            | libc::EFBIG
                    ) =>
                {
                    missing = true
                }
                Err(e) => return Err(io(e.into())),
            }
        }
        if missing {
            Self::report_skip(&self.metadata, name);
        }
        if self.copying() {
            chown_fd(
                dest,
                (
                    nix::unistd::geteuid().as_raw(),
                    nix::unistd::getegid().as_raw(),
                ),
                mode,
            )
        } else {
            same_access(source, dest)
        }
    }

    pub(super) fn publish(
        &self,
        stage: &OwnedFd,
        dir: &OwnedFd,
        name: &str,
    ) -> Result<(), Refusal> {
        self.check()?;
        if self.copying() {
            rename(stage, "item", dir, name)
        } else {
            privileged(|| rename(stage, "item", dir, name))
        }
    }

    pub(super) fn check(&self) -> Result<(), Refusal> {
        if self.cancelled.load(Relaxed) {
            return Err(refuse(
                "request-invalid",
                if self.copying() {
                    "copy cancelled or share access withdrawn"
                } else {
                    "restore cancelled or share access withdrawn"
                },
            ));
        }
        Ok(())
    }
    pub(super) fn admit(&self, dir: &OwnedFd, size: u64) -> Result<(), Refusal> {
        self.check()?;
        let index = self.entries.fetch_add(1, Relaxed);
        if index >= MAX_ENTRIES {
            return Err(refuse("request-invalid", "too many entries to copy"));
        }
        self.space(dir, size)
    }
    fn space(&self, dir: &OwnedFd, size: u64) -> Result<(), Refusal> {
        let v = rustix::fs::fstatvfs(dir).map_err(|e| io(e.into()))?;
        if !fits(v.f_bavail.saturating_mul(v.f_frsize), size) {
            return Err(refuse(
                "folder-full",
                "the destination needs 64 MiB free after copying",
            ));
        }
        Ok(())
    }
    pub(super) fn chunk(&self, dir: &OwnedFd, n: u64) -> Result<(), Refusal> {
        self.check()?;
        self.space(dir, n)?;
        self.bytes.fetch_add(n, Relaxed);
        Ok(())
    }
    pub(super) fn new_folder(&self, parent: &OwnedFd, name: &str) -> Result<New, Refusal> {
        let dir = New::folder(parent, name, 0o700)?;
        self.made.lock().unwrap().insert(dir.id()?);
        Ok(dir)
    }
    pub(super) fn made_folder(&self, dir: &OwnedFd) -> Result<(), Refusal> {
        if !self.made.lock().unwrap().contains(&id(&fstat(dir)?)) {
            return Err(swapped());
        }
        Ok(())
    }
    /// Remember a working folder, so that the next start can remove it.
    pub(super) fn note(
        &self,
        parent: &OwnedFd,
        temp: &str,
        outer: &OwnedFd,
    ) -> Result<(), Refusal> {
        self.journal
            .as_ref()
            .map_or(Ok(()), |j| j.note(parent, temp, outer))
    }
    pub(super) fn copied(&self) {
        self.files.fetch_add(1, Relaxed);
    }
    fn response(&self) -> Result<Value, Refusal> {
        match &*self.result.lock().unwrap() {
            Some((_, Ok(value))) => Ok(value.clone()),
            Some((_, Err(e))) => Err(refuse(e.0, e.1.clone())),
            None => Ok(
                json!({"job":self.id,"bytes":self.bytes.load(Relaxed),"files":self.files.load(Relaxed)}),
            ),
        }
    }
}

static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());

/// Whether a folder restore or its review runs in this share.
fn merging(jobs: &[Arc<Job>], source: &str) -> bool {
    jobs.iter()
        .any(|j| j.merge.is_some() && j.source == source && j.result.lock().unwrap().is_none())
}

pub(crate) fn restoring(dataset: &str, name: &str) -> bool {
    JOBS.lock().unwrap().iter().any(|j| {
        j.source == dataset
            && j.result.lock().unwrap().is_none()
            && (j.snapshot == name || j.safety.lock().unwrap().as_str() == name)
    })
}

pub(super) fn start(
    state: &StateFiles,
    account: &str,
    params: &Value,
    live: Place,
    from: Place,
    mut paths: Vec<String>,
    background: bool,
) -> Result<Value, Refusal> {
    let uid = param_str(params, "uid")?;
    let copy_from = from
        .live
        .is_none()
        .then(|| (from.share.name.clone(), from.share.source.clone()));
    let snapshot = if copy_from.is_some() {
        ""
    } else {
        param_str(params, "snapshot")?
    };
    let scope = if copy_from.is_some() {
        &live.path
    } else {
        &from.path
    };
    let who = owner(account)?;
    let merge = params
        .get("merge")
        .map(|_| param_str(params, "merge").map(String::from))
        .transpose()?;
    paths.sort();
    paths.dedup();
    let mut jobs = JOBS.lock().unwrap();
    jobs.retain(|j| {
        j.result
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|(end, _)| end.elapsed().as_secs() < 600)
    });
    if let Some(job) = jobs.iter().find(|j| {
        j.merge == merge
            && j.copy_from == copy_from
            && j.scope == *scope
            && j.uid == uid
            && j.source == live.share.source
            && j.snapshot == snapshot
            && j.paths == paths
            && j.result.lock().unwrap().is_none()
    }) {
        return job.response();
    }
    if merge.is_some() && merging(&jobs, &live.share.source) {
        return Err(refuse("busy", "A folder restore is already running."));
    }
    let admission = crate::cloud::UPDATE_GATE.try_read().map_err(|_| {
        refuse(
            "server-busy",
            "The server is preparing to restart after an update. Try again after it restarts.",
        )
    })?;
    let approved = match merge.as_deref() {
        None | Some("review") => None,
        Some(id) => Some(
            jobs.iter()
                .find(|j| {
                    j.id == id
                        && j.uid == uid
                        && j.source == live.share.source
                        && j.snapshot == snapshot
                        && j.scope == from.path
                })
                .and_then(|j| j.review.lock().unwrap().take())
                .ok_or_else(|| refuse("plan-stale", "Review the restore again."))?,
        ),
    };
    if jobs
        .iter()
        .filter(|j| j.result.lock().unwrap().is_none())
        .count()
        >= 4
    {
        return Err(refuse("busy", "restore queue is full"));
    }
    if jobs.len() >= 128
        && let Some(i) = jobs.iter().position(|j| j.result.lock().unwrap().is_some())
    {
        jobs.remove(i);
    }
    let mut random = [0; 16];
    getrandom(&mut random)?;
    let id = data_encoding::HEXLOWER.encode(&random);
    // A review writes nothing. Single items of a Smart folder have their own.
    let writes = approved.is_some() || (merge.is_none() && live.share.history.is_none());
    let journal = writes
        .then(|| journal::Journal::new(state, &id, &live))
        .transpose()?;
    let job = Arc::new(Job {
        merge,
        scope: scope.clone(),
        copy_from,
        id,
        journal,
        uid: uid.into(),
        source: live.share.source.clone(),
        snapshot: snapshot.into(),
        paths,
        ..Job::default()
    });
    let worker = job.clone();
    let state = state.clone();
    let account = account.to_owned();
    let name = live.share.name.clone();
    // Only the copy thread drops credentials. The supervisor must still read durable grants.
    let handle = std::thread::Builder::new()
        .spawn(move || {
            let _admission = admission;
            let params = serde_json::json!({"uid":worker.uid});
            let result = std::thread::scope(|scope| {
                let supervisor = std::thread::current();
                let progress = &worker;
                let login = &account;
                let state_ref = &state;
                let copy = std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let result = if progress.merge.is_some() {
                            merge::run(progress, state_ref, login, live, from, approved)
                        } else if let Some((_, folder)) = &live.share.history {
                            smart::restore(&live, &from, folder, login, progress, state_ref)
                        } else {
                            restore(live, from, who, progress)
                        };
                        supervisor.unpark();
                        result
                    })
                    .map_err(io)?;
                while !copy.is_finished() {
                    std::thread::park_timeout(Duration::from_millis(250));
                    if copy.is_finished() {
                        break;
                    }
                    let shares = visible(&state, &account, &params);
                    let can_read = worker.copy_from.as_ref().is_none_or(|(name, source)| {
                        shares
                            .iter()
                            .any(|s| s.name == *name && s.source == *source)
                    });
                    if !can_read
                        || !shares.iter().any(|s| {
                            s.name == name
                                && s.source == worker.source
                                && restorable(s, &worker.uid, &account)
                        })
                    {
                        worker.cancelled.store(true, Relaxed);
                    }
                }
                copy.join()
                    .map_err(|_| refuse("internal", "restore stopped"))?
            });
            if let Some(journal) = &worker.journal {
                journal.finish();
            }
            worker.made.lock().unwrap().clear();
            let result = result.map(|mut value| {
                for (key, list) in [
                    ("omitted", &worker.omitted),
                    ("metadataSkipped", &worker.metadata),
                ] {
                    let names = std::mem::take(&mut *list.lock().unwrap());
                    if !names.is_empty() {
                        value[key] = json!(names);
                    }
                }
                value
            });
            *worker.result.lock().unwrap() = Some((Instant::now(), result));
        })
        .map_err(io)?;
    jobs.push(job.clone());
    drop(jobs);
    if background {
        return Ok(json!({"job":job.id}));
    }
    handle
        .join()
        .map_err(|_| refuse("internal", "restore stopped"))?;
    job.response()
}

pub(super) fn status(uid: &str, source: &str, id: &str, cancel: bool) -> Result<Value, Refusal> {
    let jobs = JOBS.lock().unwrap();
    let job = jobs
        .iter()
        .find(|j| j.id == id && j.uid == uid && j.source == source)
        .ok_or_else(|| refuse("not-found", "no such restore"))?;
    if cancel {
        job.cancelled.store(true, Relaxed);
    }
    job.response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copying_a_tree_publishes_new_files_without_replacing_a_destination() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let from = open_root(src.path().to_str().unwrap()).unwrap();
        let to = open_root(dst.path().to_str().unwrap()).unwrap();
        let job = Job {
            copy_from: Some(("photos".into(), "albums".into())),
            ..Default::default()
        };
        let run = || {
            publish(&to, "album", &job, |stage| {
                copy(&from, "album", stage, "item", &job, None, 0)
            })
        };
        let file = src.path().join("album/picture");
        let target = dst.path().join("album/picture");
        std::fs::create_dir(src.path().join("album")).unwrap();
        std::fs::write(&file, "original").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = src.path().join("album/link");
        symlink(dst.path(), &link).unwrap();
        assert!(run().is_err());
        assert_eq!(dst.path().read_dir().unwrap().count(), 0);
        std::fs::remove_file(link).unwrap();
        run().unwrap();
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o660
        );
        std::fs::write(&file, "later").unwrap();
        assert_eq!(run().unwrap_err().0, "exists");
        assert_eq!(job.copy_name(&to, "", "album").unwrap(), "album");
        let job = Job {
            source: "albums".into(),
            ..job
        };
        assert_eq!(job.copy_name(&to, "", "album").unwrap(), "album (2)");
        assert_eq!(job.copy_name(&to, "", "old/album").unwrap(), "album");
        assert_eq!(std::fs::read(target).unwrap(), b"original");
        assert_eq!(std::fs::read(file).unwrap(), b"later");
    }

    #[test]
    fn cancellation_and_progress_require_the_same_account_and_dataset() {
        let job = Arc::new(Job {
            id: "job".into(),
            uid: "original".into(),
            source: "pool/docs".into(),
            ..Job::default()
        });
        JOBS.lock().unwrap().push(job.clone());
        assert!(status("reused", "pool/docs", "job", true).is_err());
        assert!(status("original", "pool/other", "job", true).is_err());
        assert!(job.check().is_ok());
        assert_eq!(
            status("original", "pool/docs", "job", true).unwrap()["bytes"],
            0
        );
        assert!(job.check().is_err());
    }
}
