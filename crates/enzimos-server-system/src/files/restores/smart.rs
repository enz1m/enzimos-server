//! Build one selected item, including any missing parents, in a private sibling directory. The
//! only visible change is a rename, which replaces a file only in a reviewed merge.
use super::*;
use crate::storage::smart_pools::writers::admission::MAX_PAYLOAD;
use std::fs::File;
use std::io::{Read, Write};
mod cleanup;
pub(crate) mod cloud;
use cleanup::Record;
pub(crate) use cleanup::recover;

// One bounded step or stream part per command reserved by Request::restore.
const BATCH: usize = 32;
pub(super) const FILES: usize = BATCH - 2;
const DIR: i32 = libc::O_DIRECTORY | libc::O_RDONLY;

pub(super) fn restore(
    live: &Place,
    from: &Place,
    folder: &Folder,
    account: &str,
    job: &Job,
    state: &StateFiles,
) -> Result<Value, Refusal> {
    restore_paths(job, |paths| {
        job.check()?;
        let path = &paths[0];
        let target = smart_file::Target {
            folder,
            uid: &job.uid,
            account,
            root: &live.share.path,
            relative: path,
            cancelled: job.cancelled.clone(),
        };
        let mut item = as_caller(account, live, || {
            if job.copying() {
                let (parent, name) = parent_and_name(path)?;
                let way = Way {
                    parent: open_beneath(&live.root, &live.path, DIR, 0)?,
                    existing: live.path.clone(),
                    missing: Vec::new(),
                    source: open_beneath(&from.root, &parent, DIR, 0)?,
                };
                Item::at(path, name, way)
            } else {
                Item::new(path, &live.root, &from.root)
            }
        })?;
        if item.missing.is_empty() {
            return Ok(vec![item.publish(live, &target, job, state)?.0]);
        }
        // Once the folder is back, this person may not be able to add the others.
        let paths = siblings(paths);
        item.names = paths
            .iter()
            .map(|p| parent_and_name(p).map(|(_, name)| name))
            .collect::<Result<_, _>>()?;
        item.publish(live, &target, job, state)?;
        Ok(paths.to_vec())
    })
}

/// Bring reviewed files of one folder back. Returns those that were changed
/// at the last moment and stay as they are.
pub(super) fn replace(
    live: &Place,
    from: &Place,
    target: &smart_file::Target<'_>,
    files: Vec<merge::File>,
    job: &Job,
    state: &StateFiles,
) -> Result<Vec<String>, Refusal> {
    let mut item = as_caller(target.account, from, || {
        Item::new(target.relative, &live.root, &from.root)
    })?;
    if !item.missing.is_empty() {
        return Err(merge::changed());
    }
    item.files = files;
    item.publish(live, target, job, state).map(|(_, kept)| kept)
}

fn changed() -> Refusal {
    refuse("request-invalid", "Destination folder changed")
}

enum Progress {
    Created(u64),
    More(bool),
    Published(String),
}

struct Journal {
    record: Record,
    path: std::path::PathBuf,
}
impl Journal {
    fn created(&mut self, ino: u64) -> Result<(), Refusal> {
        self.record.inode = Some(ino);
        self.record.save(&self.path)
    }
    fn finish(self, published: bool) {
        // A cancelled job needs a separate admission for rollback. Never
        // discard the journal if the pool is fenced or no longer available.
        if !published && let Err(e) = self.record.clean(&self.path) {
            tracing::warn!(reason=%e.1,"Smart restore cleanup deferred");
        } else {
            cleanup::forget(&self.path);
        }
    }
}

struct Stage {
    ancestor: String,
    parent: OwnedFd,
    temp: String,
    /// Belongs to the service. `stage` is the folder inside.
    outer: Option<OwnedFd>,
    stage: Option<OwnedFd>,
    item: Option<Id>,
    log: Option<File>,
}
impl Stage {
    fn new(ancestor: String, parent: OwnedFd) -> Result<Self, Refusal> {
        Ok(Self {
            ancestor,
            parent,
            temp: stage_name()?,
            outer: None,
            stage: None,
            item: None,
            log: None,
        })
    }

    fn journal(
        &mut self,
        target: &smart_file::Target<'_>,
        state: &StateFiles,
    ) -> Result<Journal, Refusal> {
        let record = Record::new(target, self);
        let path = state.restore_journal().join(&self.temp);
        record.save(&path)?;
        self.log = Some(File::create_new(path.with_extension("wal")).map_err(io)?);
        Ok(Journal { record, path })
    }

    fn prepare(&mut self, live: &OwnedFd) -> Result<Option<u64>, Refusal> {
        let parent = open_beneath(live, &self.ancestor, DIR, 0)?;
        if smart_file::identity(&parent)? != smart_file::identity(&self.parent)? {
            return Err(changed());
        }
        let Some(outer) = &self.outer else {
            let outer = enclose(&parent, &self.temp)?;
            let inode = fstat(&outer)?.st_ino;
            nix::unistd::fsync(&parent).map_err(errno)?;
            self.outer = Some(outer);
            return Ok(Some(inode));
        };
        if id(&stat_at(&parent, &self.temp)?) != id(&fstat(outer)?) {
            return Err(changed());
        }
        if self.stage.is_none() {
            let log = self.log.as_mut().ok_or_else(changed)?;
            let stage = privileged(|| cleanup::create(log, outer, WORK, true, 0o700))?;
            self.stage = Some(stage.0);
        }
        Ok(None)
    }

    fn publish(&self, top: &str, job: &Job) -> Result<(), Refusal> {
        let stage = self.stage.as_ref().ok_or_else(changed)?;
        nix::unistd::fsync(stage).map_err(errno)?;
        job.check()?;
        still(stage, "item", self.item)?;
        job.publish(stage, &self.parent, top)?;
        self.close()
    }

    fn close(&self) -> Result<(), Refusal> {
        let outer = self.outer.as_ref().ok_or_else(changed)?;
        close(&self.parent, &self.temp, outer)?;
        nix::unistd::fsync(&self.parent).map_err(errno)
    }
}

struct Item {
    path: String,
    tree: Stage,
    missing: Vec<(String, OwnedFd)>,
    source: OwnedFd,
    /// Several only when their folder is missing.
    names: Vec<String>,
    stack: Vec<Work>,
    ready: bool,
    /// A merge brings several files back at once, staged by position.
    files: Vec<merge::File>,
    kept: Vec<String>,
}

impl Item {
    fn publish(
        mut self,
        live: &Place,
        target: &smart_file::Target<'_>,
        job: &Job,
        state: &StateFiles,
    ) -> Result<(String, Vec<String>), Refusal> {
        let mut journal = self.tree.journal(target, state)?;
        let result = target.editor(
            |root, ()| {
                if smart_file::identity(&root)? != smart_file::identity(&live.root)? {
                    return Err(changed());
                }
                self.step(&root, job)
            },
            |turn| {
                let mut publish = false;
                loop {
                    job.check()?;
                    match turn((), publish)? {
                        Progress::Created(ino) => {
                            journal.created(ino)?;
                        }
                        Progress::More(ready) => publish = ready,
                        Progress::Published(path) => return Ok(path),
                    }
                }
            },
        );
        let kept = std::mem::take(&mut self.kept);
        drop(self);
        journal.finish(result.is_ok());
        result.map(|path| (path, kept))
    }

    fn new(path: &str, live: &OwnedFd, snapshot: &OwnedFd) -> Result<Self, Refusal> {
        let (prefix, name) = parent_and_name(path)?;
        Self::at(path, name, Way::new(live, snapshot, &prefix)?)
    }

    fn at(path: &str, name: String, way: Way) -> Result<Self, Refusal> {
        Ok(Self {
            path: path.to_owned(),
            tree: Stage::new(way.existing, way.parent)?,
            missing: way.missing,
            source: way.source,
            names: vec![name],
            stack: Vec::new(),
            ready: false,
            files: Vec::new(),
            kept: Vec::new(),
        })
    }

    fn step(&mut self, live: &OwnedFd, job: &Job) -> Result<Progress, Refusal> {
        job.check()?;
        if let Some(ino) = self.tree.prepare(live)? {
            return Ok(Progress::Created(ino));
        }
        let parent = &self.tree.parent;
        let stage = self.tree.stage.as_ref().ok_or_else(changed)?;
        if self.ready && !self.files.is_empty() {
            nix::unistd::fsync(stage).map_err(errno)?;
            for (i, file) in self.files.iter().enumerate() {
                job.check()?;
                let item = i.to_string();
                match file
                    .guard
                    .publish(stage, (&item, file.made), parent, &file.name)
                {
                    Ok(()) => (),
                    Err(e) if e.0 == merge::CHANGED => {
                        unlink_at(stage, &item, false)?;
                        self.kept.push(file.name.clone());
                    }
                    Err(e) => return Err(e),
                }
            }
            self.tree.close()?;
            return Ok(Progress::Published(self.path.clone()));
        }
        if self.ready {
            let (top, restored) = if let Some((top, _)) = self.missing.first() {
                (top.clone(), self.path.clone())
            } else {
                readable(parent, &self.names[0])?;
                let free = if job.copying() {
                    job.copy_name(parent, &self.tree.ancestor, &self.path)?
                } else {
                    free_name(parent, &self.names[0])?
                };
                let path = if self.tree.ancestor.is_empty() {
                    free.clone()
                } else {
                    format!("{}/{free}", self.tree.ancestor)
                };
                (free, path)
            };
            self.tree.publish(&top, job)?;
            return Ok(Progress::Published(restored));
        }
        if self.stack.is_empty() && !self.files.is_empty() {
            self.stack.extend((0..self.files.len()).map(Work::File));
        } else if self.stack.is_empty() {
            self.stack.push(Work::Begin {
                out: stage.try_clone().map_err(io)?,
                index: 0,
            });
        }
        let log = self.tree.log.as_mut().ok_or_else(changed)?;
        let mut bytes = MAX_PAYLOAD;
        for _ in 0..BATCH {
            job.check()?;
            let Some(work) = self.stack.pop() else {
                break;
            };
            match work {
                Work::File(i) => {
                    let file = start(
                        &self.source,
                        &self.files[i].name,
                        stage,
                        &i.to_string(),
                        None,
                        job,
                        log,
                    )?;
                    let file = file.ok_or_else(merge::changed)?;
                    self.files[i].made = file.made()?;
                    self.stack.push(file);
                }
                Work::Begin { out, index } => {
                    // The missing folders, then what goes into the last one.
                    let name = match index.checked_sub(self.missing.len()) {
                        None => &self.missing[index].0,
                        Some(i) => &self.names[i],
                    };
                    let dest = if index == 0 { "item" } else { name };
                    if let Some((_, original)) = self.missing.get(index) {
                        let child = create_dir(&out, dest, 0o700, log)?;
                        if index == 0 {
                            self.tree.item = Some(child.id()?);
                        }
                        let out = child.try_clone().map_err(io)?;
                        self.stack.push(Work::Seal(
                            child,
                            original.try_clone().map_err(io)?,
                            name.clone(),
                        ));
                        self.stack.push(Work::Begin {
                            out,
                            index: index + 1,
                        });
                    } else {
                        let existing = self.missing.is_empty().then_some(parent);
                        if index + 1 < self.missing.len() + self.names.len() {
                            self.stack.push(Work::Begin {
                                out: out.try_clone().map_err(io)?,
                                index: index + 1,
                            });
                        }
                        let work = start(&self.source, name, &out, dest, existing, job, log)?
                            .ok_or_else(|| {
                                refuse("request-invalid", "only files and folders can be restored")
                            })?;
                        if index == 0 {
                            self.tree.item = work.made()?;
                        }
                        self.stack.push(work);
                    }
                }
                Work::Visit {
                    folder,
                    source,
                    mut entries,
                    out,
                    existing,
                } => {
                    let Some(entry) = entries.next() else {
                        self.stack.push(Work::Seal(out, source, folder));
                        continue;
                    };
                    let entry = entry.map_err(|e| io(e.into()))?;
                    let name = entry
                        .file_name()
                        .to_str()
                        .map_err(|_| refuse("request-invalid", "invalid file name"))?;
                    let child = if hidden(name) {
                        job.omit(name);
                        None
                    } else if matches!(name, "." | "..")
                        || name.starts_with(UPLOAD_PREFIX)
                        || name.starts_with(STAGE)
                    {
                        None
                    } else {
                        start(&source, name, &out, name, existing.as_ref(), job, log)?
                    };
                    self.stack.push(Work::Visit {
                        folder,
                        source,
                        entries,
                        out,
                        existing,
                    });
                    if let Some(child) = child {
                        if self.stack.len() > 128 {
                            return Err(refuse("request-invalid", "folder nesting too deep"));
                        }
                        self.stack.push(child);
                    }
                }
                Work::Seal(dir, original, folder) => {
                    job.access(&original, &dir, 0o2770, &folder)?
                }
                Work::Copy {
                    mut source,
                    mut output,
                    before,
                    mut left,
                } => {
                    let mut buf = vec![0; left.min(1024 * 1024) as usize];
                    while left > 0 && bytes > 0 {
                        job.check()?;
                        let n = buf.len().min(bytes).min(left as usize);
                        source.read_exact(&mut buf[..n]).map_err(io)?;
                        job.chunk(stage, n as u64)?;
                        output.write_all(&buf[..n]).map_err(io)?;
                        bytes -= n;
                        left -= n as u64;
                    }
                    if left == 0 {
                        if job.copying() {
                            if version(&source)? != before {
                                return Err(swapped());
                            }
                        } else {
                            keep_date(&source, &output)?;
                        }
                        job.copied();
                    } else {
                        self.stack.push(Work::Copy {
                            source,
                            output,
                            before,
                            left,
                        });
                    }
                    if bytes == 0 {
                        break;
                    }
                }
            }
        }
        self.ready = self.stack.is_empty();
        Ok(Progress::More(self.ready))
    }
}

enum Work {
    File(usize),
    Begin {
        out: OwnedFd,
        index: usize,
    },
    Visit {
        folder: String,
        source: OwnedFd,
        entries: rustix::fs::Dir,
        out: New,
        existing: Option<OwnedFd>,
    },
    /// A finished folder and its earlier version.
    Seal(New, OwnedFd, String),
    Copy {
        source: File,
        output: File,
        before: (u64, std::time::SystemTime),
        left: u64,
    },
}

impl Work {
    fn made(&self) -> Result<Option<Id>, Refusal> {
        use std::os::unix::fs::MetadataExt;
        Ok(match self {
            Work::Visit { out, .. } | Work::Seal(out, _, _) => Some(out.id()?),
            Work::Copy { output, .. } => {
                let info = output.metadata().map_err(io)?;
                Some((info.dev(), info.ino()))
            }
            Work::File(_) | Work::Begin { .. } => None,
        })
    }
}

fn create_dir(parent: &OwnedFd, name: &str, mode: u32, log: &mut File) -> Result<New, Refusal> {
    cleanup::create(log, parent, name, true, 0o700 | (mode & 0o070))
}

fn start(
    from: &OwnedFd,
    name: &str,
    out: &OwnedFd,
    dest: &str,
    existing: Option<&OwnedFd>,
    job: &Job,
    log: &mut File,
) -> Result<Option<Work>, Refusal> {
    let st = stat_at(from, name)?;
    if !job.copying() && !is_file(&st) && !is_dir(&st) {
        job.omit(name);
        return Ok(None);
    }
    let current = existing.map(|fd| readable(fd, name)).transpose()?.flatten();
    if is_file(&st) {
        let source = open_beneath(
            from,
            name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0,
        )?;
        let source = File::from(source);
        let before = version(&source)?;
        job.admit(out, before.0)?;
        let fd = cleanup::create(log, out, dest, false, 0o600)?;
        job.access(&source, &fd, 0o660, name)?;
        Ok(Some(Work::Copy {
            source,
            output: fd.0.into(),
            before,
            left: before.0,
        }))
    } else if is_dir(&st) {
        job.admit(out, 0)?;
        let existing = match (existing, current) {
            (Some(fd), Some(info)) if is_dir(&info) => Some(open_beneath(fd, name, DIR, 0)?),
            _ => None,
        };
        let source = open_beneath(from, name, DIR, 0)?;
        let entries = rustix::fs::Dir::read_from(&source).map_err(|e| io(e.into()))?;
        Ok(Some(Work::Visit {
            folder: name.into(),
            source,
            entries,
            out: create_dir(out, dest, 0o700, log)?,
            existing,
        }))
    } else {
        Err(refuse(
            "request-invalid",
            format!(
                "Cannot {} “{name}”. Only regular files and folders are supported.",
                if job.copying() { "copy" } else { "restore" }
            ),
        ))
    }
}

#[cfg(test)]
mod tests;

fn version(source: &File) -> Result<(u64, std::time::SystemTime), Refusal> {
    let meta = source.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(swapped());
    }
    Ok((meta.len(), meta.modified().map_err(io)?))
}
