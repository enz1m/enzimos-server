use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use std::time::{Duration, Instant};

const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const MAX_ENTRIES: u64 = 100_000;
const RESERVE: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Job {
    id: String,
    uid: String,
    source: String,
    snapshot: String,
    pub(super) paths: Vec<String>,
    cancelled: Arc<AtomicBool>,
    entries: AtomicU64,
    bytes: AtomicU64,
    files: AtomicU64,
    result: Mutex<Option<(Instant, Result<Value, Refusal>)>>,
}

impl Job {
    pub(super) fn check(&self) -> Result<(), Refusal> {
        if self.cancelled.load(Relaxed) {
            return Err(refuse(
                "request-invalid",
                "restore cancelled or share access withdrawn",
            ));
        }
        Ok(())
    }
    pub(super) fn admit(&self, dir: &OwnedFd, size: u64) -> Result<(), Refusal> {
        self.check()?;
        let index = self.entries.fetch_add(1, Relaxed);
        if self.source.starts_with("smart:")
            && (index >= 16
                || size.saturating_add(self.bytes.load(Relaxed))
                    > crate::storage::smart_pools::writers::admission::MAX_PAYLOAD as u64)
        {
            return Err(refuse(
                "request-invalid",
                "Smart restore allows 16 entries and 8 MiB per turn. Use SMB Previous Versions for larger copies.",
            ));
        }
        if index >= MAX_ENTRIES {
            return Err(refuse("request-invalid", "restore exceeds 100,000 entries"));
        }
        if size > MAX_BYTES - self.bytes.load(Relaxed) {
            return Err(refuse("request-invalid", "restore exceeds 64 GiB"));
        }
        self.space(dir, size)
    }
    fn space(&self, dir: &OwnedFd, size: u64) -> Result<(), Refusal> {
        let v = rustix::fs::fstatvfs(dir).map_err(|e| io(e.into()))?;
        if v.f_bavail.saturating_mul(v.f_frsize) < size + RESERVE {
            return Err(refuse(
                "request-invalid",
                "restore requires 64 MiB free after copying",
            ));
        }
        Ok(())
    }
    pub(super) fn chunk(&self, dir: &OwnedFd, n: u64) -> Result<(), Refusal> {
        self.check()?;
        self.space(dir, n)?;
        if self.bytes.fetch_add(n, Relaxed) + n > MAX_BYTES {
            return Err(refuse("request-invalid", "restore exceeds 64 GiB"));
        }
        Ok(())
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
    let snapshot = param_str(params, "snapshot")?;
    let who = owner(account)?;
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
        j.uid == uid
            && j.source == live.share.source
            && j.snapshot == snapshot
            && j.paths == paths
            && j.result.lock().unwrap().is_none()
    }) {
        return job.response();
    }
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
    let job = Arc::new(Job {
        id: data_encoding::HEXLOWER.encode(&random),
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
            let folder = live.share.history.as_ref().map(|(_, f)| f.clone());
            let params = serde_json::json!({"uid":worker.uid});
            let copy_job = || {
                std::thread::scope(|scope| {
                    let supervisor = std::thread::current();
                    let progress = &worker;
                    let copy = std::thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            let result = restore(live, from, who, progress);
                            supervisor.unpark();
                            result
                        })
                        .map_err(io)?;
                    while !copy.is_finished() {
                        std::thread::park_timeout(Duration::from_millis(250));
                        if !copy.is_finished()
                            && !visible(&state, &account, &params).iter().any(|s| {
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
                })
            };
            let result = match folder {
                Some(f) => readiness::restore(
                    &f,
                    &worker.uid,
                    &account,
                    worker.cancelled.clone(),
                    copy_job,
                ),
                None => copy_job(),
            };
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
    #[test]
    fn smart_restore_turn_is_bounded_before_copy() {
        let job = Job {
            source: "smart:folder".into(),
            ..Default::default()
        };
        let fd: OwnedFd = std::fs::File::open(".").unwrap().into();
        assert!(job.admit(&fd, (8 << 20) + 1).is_err());
        job.entries.store(16, Relaxed);
        assert!(job.admit(&fd, 0).is_err());
    }

    #[test]
    fn limits_are_cumulative() {
        let dir = open_root(".").unwrap();
        let job = Job::default();
        job.bytes.store(MAX_BYTES, Relaxed);
        assert!(job.admit(&dir, 1).is_err());
        job.entries.store(MAX_ENTRIES, Relaxed);
        assert!(job.admit(&dir, 0).is_err());
    }
}
