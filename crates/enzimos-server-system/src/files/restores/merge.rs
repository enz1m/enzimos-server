//! Merge a reviewed tree. Only the two snapshot names and destination survive
//! a restart. A new review compares unfinished files with the original safety copy.
use super::*;
use crate::storage::smart_pools::writers::admission::MAX_PAYLOAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;

const DIR: i32 = libc::O_RDONLY | libc::O_DIRECTORY;
type Result<T, E = Refusal> = std::result::Result<T, E>;
type Identity = (u64, u32, u32, u64);
use smart_file::identity;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp(u64, u64, i64, i64, i64, i64, i64);
fn stamp(s: &libc::stat) -> Stamp {
    Stamp(
        s.st_dev,
        s.st_ino,
        s.st_size,
        s.st_mtime,
        s.st_mtime_nsec,
        s.st_ctime,
        s.st_ctime_nsec,
    )
}

pub(super) const CHANGED: &str = "restore-changed";
pub(super) fn changed() -> Refusal {
    refuse(CHANGED, "Changed meanwhile, kept")
}

fn lost() -> Refusal {
    refuse(
        "not-found",
        "An earlier version is no longer available. The restore stopped.",
    )
}

#[derive(Clone, Copy)]
pub(super) struct Guard(pub Option<Stamp>);
impl Guard {
    pub(super) fn publish(
        self,
        stage: &OwnedFd,
        (item, made): (&str, Option<Id>),
        parent: &OwnedFd,
        name: &str,
    ) -> Result<()> {
        still(stage, item, made)?;
        let Some(expected) = self.0 else {
            return rename(stage, item, parent, name)
                .map_err(|e| if e.0 == "exists" { changed() } else { e });
        };
        let current = stat_at(parent, name).map_err(|_| changed())?;
        if !is_file(&current) || stamp(&current) != expected {
            return Err(changed());
        }
        rustix::fs::renameat(stage, item, parent, name).map_err(|e| io(e.into()))
    }
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
struct Record {
    uid: String,
    source: String,
    path: String,
    snapshot: String,
    safety: String,
    stage: Option<(String, String, u64)>,
}

fn marker(state: &StateFiles, source: &str, uid: &str) -> std::path::PathBuf {
    let key = Sha256::digest(format!("{uid}\0{source}"));
    state
        .restore_journal()
        .with_file_name("folder-restores")
        .join(data_encoding::HEXLOWER.encode(&key))
}

fn read(path: &std::path::Path) -> Result<Option<Record>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| refuse("state-unreadable", "Cannot read interrupted restore.")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

pub(in crate::files) fn interrupted(state: &StateFiles, s: &Visible, params: &Value) -> Value {
    let Some(uid) = params["uid"].as_str() else {
        return Value::Null;
    };
    if merging(&JOBS.lock().unwrap(), &s.source) {
        return Value::Null;
    }
    read(&marker(state, &s.source, uid))
        .ok()
        .flatten()
        .map(|r| json!({"snapshot":r.snapshot,"path":r.path}))
        .unwrap_or_default()
}

/// A file of a Smart folder to bring back.
pub(super) struct File {
    pub name: String,
    pub guard: Guard,
    pub made: Option<Id>,
}

struct Entry {
    path: String,
    before: Option<Stamp>,
    dir: bool,
    size: u64,
}

impl Entry {
    fn parent(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(parent, _)| parent)
    }
}

#[derive(Default)]
pub(super) struct Review {
    entries: Vec<Entry>,
    needed: u64,
    missing: u64,
    changed: u64,
    equal: u64,
    skipped: u64,
    kept: u64,
    issues: Vec<Value>,
    record: Option<Record>,
    roots: Option<(Identity, Identity)>,
}

impl Review {
    fn skip(&mut self, path: &str, kept: bool) {
        if kept {
            self.kept += 1
        } else {
            self.skipped += 1
        }
        if self.issues.len() < 100 {
            self.issues.push(json!({"path":path,"kept":kept}))
        }
    }
    fn report(&self, job: &Job, free: u64, done: bool) -> Value {
        json!({"restored":[],"merge":{"review":job.id,"missing":self.missing,"changed":self.changed,"equal":self.equal,
        "skipped":self.skipped,"kept":self.kept,"issues":self.issues,"available":free,"needed":self.needed,
        "fits":fits(free,self.needed),"done":done,"copied":job.files.load(Relaxed)}})
    }
}

fn info(root: &OwnedFd, path: &str) -> Result<Option<libc::stat>> {
    match open_beneath(root, path, libc::O_PATH, 0) {
        Ok(fd) => {
            let st = fstat(&fd)?;
            // A nested Btrfs subvolume can share its parent's mount.
            if st.st_dev != fstat(root)?.st_dev {
                return Err(refuse("request-invalid", "Outside this snapshot"));
            }
            Ok(Some(st))
        }
        Err(Refusal("not-found", _)) => Ok(None),
        Err(e) => Err(e),
    }
}

fn same(job: &Job, a: &OwnedFd, b: &OwnedFd, path: &str) -> Result<bool> {
    let file = |root| {
        open_beneath(root, path, libc::O_RDONLY | libc::O_NONBLOCK, 0).map(std::fs::File::from)
    };
    let mut a = file(a)?;
    let mut b = file(b)?;
    let len = a.metadata().map_err(io)?.len();
    if len != b.metadata().map_err(io)?.len() {
        return Ok(false);
    }
    let streams = |file: &std::fs::File| -> Result<Vec<_>> {
        Ok(attributes(file)?
            .into_iter()
            .filter(|key| key.starts_with(b"user.DosStream."))
            .collect())
    };
    let names = streams(&a)?;
    if names != streams(&b)? {
        return Ok(false);
    }
    for name in names {
        job.check()?;
        if attribute(&a, &name)? != attribute(&b, &name)? {
            return Ok(false);
        }
    }
    let mut left = vec![0; 128 * 1024];
    let mut right = left.clone();
    let mut remaining = len;
    while remaining > 0 {
        job.check()?;
        let n = remaining.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..n]).map_err(io)?;
        b.read_exact(&mut right[..n]).map_err(io)?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

/// The review compared the contents. Here the file must still be the reviewed
/// one and be in the safety copy.
fn untouched(live: &OwnedFd, safety: &OwnedFd, path: &str, before: Option<Stamp>) -> Result<bool> {
    let current = info(live, path)?;
    if current.as_ref().map(stamp) != before {
        return Ok(false);
    }
    match (current, info(safety, path)?) {
        (None, None) => Ok(true),
        (Some(c), Some(s)) => Ok(is_file(&s) && c.st_size == s.st_size),
        _ => Ok(false),
    }
}

struct Scan<'a> {
    job: &'a Job,
    live: &'a OwnedFd,
    from: &'a OwnedFd,
    safety: Option<&'a OwnedFd>,
    review: &'a mut Review,
}

impl Scan<'_> {
    fn visit(&mut self, path: &str, depth: usize) -> Result<()> {
        if depth > 128 {
            return Err(refuse("request-invalid", "Folder nesting too deep"));
        }
        let st = info(self.from, path)?.ok_or_else(lost)?;
        let current = info(self.live, path)?;
        let dir = is_dir(&st);
        let before = current.as_ref().map(stamp);
        if dir {
            let source = open_beneath(self.from, path, DIR, 0)?;
            if let Some(c) = current {
                if !is_dir(&c) {
                    return Err(refuse("request-invalid", "Not a directory"));
                }
                open_beneath(self.live, path, DIR, 0)?;
            } else if let Some(s) = self.safety
                && info(s, path)?.is_some()
            {
                return Err(changed());
            } else {
                self.add(path, None, true, 0);
            }
            for item in rustix::fs::Dir::read_from(&source).map_err(|e| io(e.into()))? {
                self.job.check()?;
                if self.job.entries.fetch_add(1, Relaxed) >= MAX_ENTRIES {
                    return Err(refuse(
                        "restore-limit",
                        "Restore smaller folders separately.",
                    ));
                }
                let item = item.map_err(|e| io(e.into()))?;
                let name = item.file_name().to_string_lossy();
                if matches!(&*name, "." | "..")
                    || (path.is_empty() && hidden(&name))
                    || name.starts_with(STAGE)
                    || name.starts_with(UPLOAD_PREFIX)
                {
                    continue;
                }
                let child = if path.is_empty() {
                    name.to_string()
                } else {
                    format!("{path}/{name}")
                };
                if item.file_name().to_str().is_err() || valid_name(&name).is_err() {
                    self.review.skip(&child, false);
                    continue;
                }
                if let Err(e) = self.visit(&child, depth + 1) {
                    self.job.check()?;
                    if e.0 == "restore-limit" {
                        return Err(e);
                    }
                    self.review.skip(&child, e.0 == CHANGED);
                }
            }
        } else if is_file(&st)
            && st.st_nlink == 1
            && current
                .as_ref()
                .is_none_or(|s| is_file(s) && s.st_nlink == 1)
        {
            open_beneath(self.from, path, libc::O_RDONLY, 0)?;
            if before.is_some() {
                if same(self.job, self.from, self.live, path)? {
                    self.review.equal += 1;
                    return Ok(());
                }
                open_beneath(self.live, path, libc::O_WRONLY | libc::O_NONBLOCK, 0)?;
            }
            if let Some(s) = self.safety {
                let saved = info(s, path)?;
                let kept = match (&before, saved) {
                    (None, None) => true,
                    (Some(_), Some(s2)) if is_file(&s2) => same(self.job, self.live, s, path)?,
                    _ => false,
                };
                if !kept {
                    return Err(changed());
                }
            }
            self.add(path, before, false, st.st_size as u64);
        } else {
            self.review.skip(path, false)
        }
        Ok(())
    }
    fn add(&mut self, path: &str, before: Option<Stamp>, dir: bool, size: u64) {
        if before.is_some() {
            self.review.changed += 1
        } else {
            self.review.missing += 1
        }
        self.review.needed = self.review.needed.saturating_add(size.saturating_add(4096));
        self.review.entries.push(Entry {
            path: path.into(),
            before,
            dir,
            size,
        });
    }
}

fn snapshot(
    state: &StateFiles,
    job: &Job,
    account: &str,
    live: &Place,
    name: &str,
) -> Result<Place> {
    *job.safety.lock().unwrap() = name.into();
    let params = json!({"uid":job.uid,"share":live.share.name,"snapshot":name});
    let p = place(state, account, &params, false).map_err(|_| lost())?;
    if p.share.source != job.source {
        return Err(lost());
    }
    Ok(p)
}

fn cleanup(account: &str, live: &Place, r: &Record, pinned: Option<&OwnedFd>) {
    let Some((parent, temp, ino)) = &r.stage else {
        return;
    };
    if let Err(e) = owner(account).and_then(|who| {
        as_restorer(who, live, || {
            let reopened;
            let dir = match pinned {
                Some(dir) => dir,
                None => {
                    reopened = open_beneath(&live.root, parent, DIR, 0)?;
                    &reopened
                }
            };
            remove_stage(dir, temp, *ino)
        })
    }) && e.0 != "not-found"
    {
        tracing::warn!(reason=%e.1,"unfinished restore file not removed");
    }
}

fn remove_stage(dir: &OwnedFd, temp: &str, ino: u64) -> Result<()> {
    let outer = privileged(|| open_beneath(dir, temp, DIR, 0))?;
    let s = fstat(&outer)?;
    let me = nix::unistd::geteuid().as_raw();
    if s.st_ino != ino || ![0, me].contains(&s.st_uid) || s.st_mode & 0o077 != 0 {
        return Err(changed());
    }
    if let Ok(stage) = privileged(|| open_beneath(&outer, WORK, DIR, 0))
        && stat_at(&stage, "item").is_ok_and(|st| is_file(&st))
    {
        unlink_at(&stage, "item", false)?
    }
    close(dir, temp, &outer)
}

struct Apply<'a> {
    job: &'a Job,
    live: &'a Place,
    from: &'a Place,
    safety: &'a Place,
    account: &'a str,
    state: &'a StateFiles,
    record: Record,
    /// The folder being filled and its private working folder.
    stage: Option<(OwnedFd, New)>,
    kept: [String; 2],
    who: (u32, u32),
}

impl Drop for Apply<'_> {
    fn drop(&mut self) {
        cleanup(
            self.account,
            self.live,
            &self.record,
            self.stage.as_ref().map(|(dir, _)| dir),
        );
    }
}

impl Apply<'_> {
    fn verify(&self) -> Result<()> {
        self.job.check()?;
        for (p, path) in [self.from, self.safety].into_iter().zip(&self.kept) {
            if identity(&open_root(path).map_err(|_| lost())?)? != identity(&p.root)? {
                return Err(lost());
            }
        }
        if identity(&open_root(&self.live.share.path)?)? != identity(&self.live.root)? {
            return Err(refuse(
                "pool-not-mounted",
                "The folder was closed. The restore stopped.",
            ));
        }
        Ok(())
    }
    fn directories(&self, entries: &[Entry]) -> Result<Vec<String>> {
        let (root, from) = (&self.live.root, &self.from.root);
        let make = |e: &Entry| {
            if info(root, &e.path)?.is_some() || info(&self.safety.root, &e.path)?.is_some() {
                return Err(changed());
            }
            let (parent, name) = parent_and_name(&e.path)?;
            let parent = ensure_dirs(root, from, &parent, self.job)?;
            let original = open_beneath(from, &e.path, DIR, 0)?;
            make_dir(&parent, &name, &original, self.job)
        };
        as_restorer(self.who, self.live, || {
            let mut kept = Vec::new();
            for e in entries {
                match make(e) {
                    Err(Refusal(CHANGED | "exists", _)) => kept.push(e.path.clone()),
                    other => other?,
                }
            }
            Ok(kept)
        })
    }
    fn untouched(&self, e: &Entry) -> Result<bool> {
        as_restorer(self.who, self.live, || {
            untouched(&self.live.root, &self.safety.root, &e.path, e.before)
        })
    }
    /// How many of the next entries go together. A Smart folder saves several
    /// files of one folder in the same turn.
    fn together(&self, next: &[Entry]) -> usize {
        if self.live.share.history.is_none() {
            return 1;
        }
        let (mut bytes, mut edits) = (0, 0);
        next.iter()
            .take_while(|e| {
                edits += if e.dir { 3 } else { 1 };
                let more = bytes < MAX_PAYLOAD as u64 && edits <= smart::FILES;
                bytes += e.size;
                more && e.dir == next[0].dir && (e.dir || e.parent() == next[0].parent())
            })
            .count()
    }
    /// Entries of a Smart folder that go together. Returns those kept.
    fn smart(&self, folder: &Folder, entries: &[Entry]) -> Result<Vec<String>> {
        let target = smart_file::Target {
            folder,
            uid: &self.job.uid,
            account: self.account,
            root: &self.live.share.path,
            relative: &entries[0].path,
            cancelled: self.job.cancelled.clone(),
        };
        if entries[0].dir {
            let mut grant = readiness::Restore::new(folder, &self.job.uid, self.account)?;
            return grant.turn(true, self.job.cancelled.clone(), || {
                if identity(&open_root(&self.live.share.path)?)? != identity(&self.live.root)? {
                    return Err(changed());
                }
                self.directories(entries)
            });
        }
        let mut kept = Vec::new();
        let mut files = Vec::new();
        for e in entries {
            if self.untouched(e)? {
                files.push(File {
                    name: parent_and_name(&e.path)?.1,
                    guard: Guard(e.before),
                    made: None,
                });
            } else {
                kept.push(e.path.clone());
            }
        }
        if files.is_empty() {
            return Ok(kept);
        }
        let late = smart::replace(self.live, self.from, &target, files, self.job, self.state)?;
        let parent = entries[0].parent();
        kept.extend(late.into_iter().map(|name| {
            if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            }
        }));
        Ok(kept)
    }
    fn one(&mut self, e: &Entry) -> Result<()> {
        if let Some((_, folder)) = &self.live.share.history {
            let kept = self.smart(folder, std::slice::from_ref(e))?;
            return if kept.is_empty() {
                Ok(())
            } else {
                Err(changed())
            };
        }
        if e.dir {
            return if self.directories(std::slice::from_ref(e))?.is_empty() {
                Ok(())
            } else {
                Err(changed())
            };
        }
        if !self.untouched(e)? {
            return Err(changed());
        }
        let guard = Guard(e.before);
        let (parent, name) = parent_and_name(&e.path)?;
        let Self {
            live,
            from,
            account,
            job,
            state,
            record,
            stage,
            who,
            ..
        } = self;
        // Keep one private directory for adjacent files with the same parent.
        let dir = as_restorer(*who, live, || open_beneath(&live.root, &parent, DIR, 0))?;
        if record.stage.as_ref().is_none_or(|(p, _, _)| *p != parent) {
            cleanup(account, live, record, stage.take().map(|(d, _)| d).as_ref());
            let (temp, outer, work) = as_restorer(*who, live, || workspace(&dir, job))?;
            let ino = fstat(&outer)?.st_ino;
            *stage = Some((dir.try_clone().map_err(io)?, work));
            record.stage = Some((parent.clone(), temp, ino));
            crate::storage::state::write(&marker(state, &job.source, &job.uid), record)?;
        }
        let (_, stage) = stage.as_ref().ok_or_else(changed)?;
        as_restorer(*who, live, || {
            let step = || {
                let src = open_beneath(&from.root, &parent, DIR, 0)?;
                let made = copy(&src, &name, stage, "item", job, None, 0)?;
                job.check()?;
                if identity(&open_beneath(&live.root, &parent, DIR, 0)?)? != identity(&dir)? {
                    return Err(changed());
                }
                guard.publish(stage, ("item", made), &dir, &name)
            };
            step().inspect_err(|_| {
                let _ = unlink_at(stage, "item", false);
            })
        })
    }
}

/// Forget an interrupted restore. What it restored stays.
pub(in crate::files) fn dismiss(
    state: &StateFiles,
    account: &str,
    uid: &str,
    live: &Place,
) -> Result<Value> {
    let path = marker(state, &live.share.source, uid);
    if let Some(r) = read(&path)? {
        cleanup(account, live, &r, None);
        std::fs::remove_file(path).map_err(io)?;
    }
    Ok(json!({}))
}

pub(super) fn run(
    job: &Job,
    state: &StateFiles,
    account: &str,
    live: Place,
    from: Place,
    approved: Option<Review>,
) -> Result<Value> {
    let restoring = approved.is_some();
    let result = merge(job, state, account, &live, from, approved);
    if restoring
        && job.cancelled.load(Relaxed)
        && let Err(e) = dismiss(state, account, &job.uid, &live)
    {
        tracing::warn!(reason=%e.1,"cancelled restore not forgotten");
    }
    result
}

fn merge(
    job: &Job,
    state: &StateFiles,
    account: &str,
    live: &Place,
    from: Place,
    approved: Option<Review>,
) -> Result<Value> {
    let path = marker(state, &job.source, &job.uid);
    let last = read(&path)?;
    let roots = Some((identity(&live.root)?, identity(&from.root)?));
    // An interrupted restore goes on only from its own safety copy. Any other
    // restore starts fresh.
    let resumed = last
        .clone()
        .filter(|r| r.snapshot == job.snapshot && r.path == job.scope)
        .map(|r| {
            snapshot(state, job, account, live, &r.safety)
                .map(|p| (r, p))
                .map_err(|_| refuse("restore-interrupted", "The safety copy is unavailable. Dismiss the interrupted restore and start a new one."))
        }).transpose()?;
    let v = rustix::fs::fstatvfs(&live.root).map_err(|e| io(e.into()))?;
    let free = v.f_bavail.saturating_mul(v.f_frsize);
    let Some(mut review) = approved else {
        let mut review = Review {
            record: last,
            roots,
            ..Default::default()
        };
        as_caller(account, &from, || {
            open_beneath(&from.root, &job.scope, DIR, 0)?;
            Scan {
                job,
                live: &live.root,
                from: &from.root,
                safety: resumed.as_ref().map(|(_, p)| &p.root),
                review: &mut review,
            }
            .visit(&job.scope, 0)
        })?;
        let value = review.report(job, free, false);
        *job.review.lock().unwrap() = Some(review);
        return Ok(value);
    };
    if review.roots != roots || review.record != last {
        return Err(refuse("plan-stale", "Review the restore again."));
    }
    job.space(&live.root, review.needed)?;
    if let Some(r) = &last {
        cleanup(account, live, r, None)
    }
    let (record, safety) = if let Some((r, p)) = resumed {
        (Record { stage: None, ..r }, p)
    } else {
        if review.entries.is_empty() {
            return Ok(review.report(job, free, true));
        }
        let name = if let Some((_, f)) = &live.share.history {
            readiness::save_before_restore(state, f)?
        } else {
            let name = format!("before-restore-{}", &job.id[..16]);
            crate::storage::snapshots::save_before_restore(state, &job.source, &name)?;
            name
        };
        let safety = snapshot(state, job, account, live, &name)?;
        (
            Record {
                uid: job.uid.clone(),
                source: job.source.clone(),
                snapshot: job.snapshot.clone(),
                path: job.scope.clone(),
                safety: name,
                stage: None,
            },
            safety,
        )
    };
    crate::storage::state::write(&path, &record)?;
    let at = |p: &Place, name: &str| match &p.share.history {
        Some((home, _)) => Ok(format!("{home}/.history-{name}")),
        None => snapshot_root(state, &p.share, name),
    };
    let mut apply = Apply {
        job,
        state,
        account,
        live,
        from: &from,
        safety: &safety,
        kept: [at(&from, &job.snapshot)?, at(&safety, &record.safety)?],
        record,
        stage: None,
        who: owner(account)?,
    };
    // Folders first, then the files of each folder together.
    let mut entries = std::mem::take(&mut review.entries);
    entries.sort_by(|a, b| match (a.dir, b.dir) {
        (false, false) => a.parent().cmp(b.parent()),
        (a, b) => b.cmp(&a),
    });
    let mut left = &entries[..];
    while !left.is_empty() {
        apply.verify()?;
        let (next, rest) = left.split_at(apply.together(left));
        left = rest;
        if next.len() > 1
            && let Some((_, folder)) = &live.share.history
        {
            if let Ok(kept) = apply.smart(folder, next) {
                kept.iter().for_each(|path| review.skip(path, true));
                continue;
            }
            apply.verify()?;
        }
        for e in next {
            let Err(problem) = apply.one(e) else { continue };
            // A problem with one file is listed. One with the folder itself,
            // its space or its earlier versions ends the restore.
            apply.verify()?;
            match problem.0 {
                CHANGED | "exists" | "not-found" => review.skip(&e.path, true),
                "command-failed" | "request-invalid" => review.skip(&e.path, false),
                _ => {
                    // Say so when it is only the space.
                    job.space(&live.root, e.size)?;
                    return Err(problem);
                }
            }
        }
    }
    drop(apply);
    // Until here a power cut may undo the last files. Continuing finds them.
    rustix::fs::syncfs(&live.root).map_err(|e| io(e.into()))?;
    std::fs::remove_file(path).map_err(io)?;
    Ok(review.report(job, free, true))
}

#[test]
fn merge_keeps_new_files_and_edits_across_a_second_review() {
    let dirs = [
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    ];
    let [live, from, safety] = dirs
        .each_ref()
        .map(|p| open_root(p.path().to_str().unwrap()).unwrap());
    for name in ["equal", "edited", "missing", "changed"] {
        std::fs::write(dirs[1].path().join(name), "then").unwrap();
    }
    for i in [0, 2] {
        for (name, data) in [
            ("equal", "then"),
            ("changed", "now"),
            ("edited", "now"),
            ("new", "keep"),
        ] {
            std::fs::write(dirs[i].path().join(name), data).unwrap();
        }
    }
    std::fs::write(dirs[0].path().join("edited"), "later").unwrap();
    std::os::unix::fs::symlink("equal", dirs[1].path().join("link")).unwrap();
    let mut review = Review::default();
    Scan {
        job: &Job::default(),
        live: &live,
        from: &from,
        safety: Some(&safety),
        review: &mut review,
    }
    .visit("", 0)
    .unwrap();
    assert_eq!(
        (
            review.missing,
            review.changed,
            review.equal,
            review.skipped,
            review.kept
        ),
        (1, 1, 1, 1, 1)
    );
    let guard = Guard(
        review
            .entries
            .iter()
            .find(|e| e.path == "changed")
            .unwrap()
            .before,
    );
    std::fs::write(dirs[0].path().join("changed"), "racing writer").unwrap();
    let made = stat_at(&from, "changed").ok().map(|st| id(&st));
    assert_eq!(
        guard
            .publish(&from, ("changed", made), &live, "changed")
            .unwrap_err()
            .0,
        "restore-changed"
    );
}
