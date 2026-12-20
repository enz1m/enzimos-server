//! Build one selected item, including any missing parents, in a private
//! sibling directory. The only visible change is a no-replace rename.
use super::*;
use crate::storage::smart_pools::writers::admission::MAX_PAYLOAD;
use std::fs::File;
use std::io::{Read, Write};
mod cleanup;
pub(crate) mod cloud;
use cleanup::Record;
pub use cleanup::recover_staged_restores;

// Leave room for both metadata and sync operations in the writer's command budget.
const BATCH: usize = 8;
const DIR: i32 = libc::O_DIRECTORY | libc::O_RDONLY;

pub(super) fn restore(
    live: &Place,
    from: &Place,
    folder: &Folder,
    account: &str,
    job: &Job,
    state: &StateFiles,
) -> Result<Value, Refusal> {
    restore_paths(job, |path| {
        job.check()?;
        let target = smart_file::Target {
            folder,
            uid: &job.uid,
            account,
            root: &live.share.path,
            relative: path,
            cancelled: job.cancelled.clone(),
        };
        let mut item = as_caller(account, from, || Item::new(path, &live.root, &from.root))?;
        let mut journal = item.tree.journal(&target, state)?;
        let result = target.editor(
            |root, ()| {
                if smart_file::identity(&root)? != smart_file::identity(&live.root)? {
                    return Err(changed());
                }
                item.step(&root, job)
            },
            |turn| loop {
                job.check()?;
                match turn(())? {
                    Progress::Created(ino) => {
                        journal.created(ino)?;
                    }
                    Progress::More => (),
                    Progress::Published(path) => return Ok(path),
                }
            },
        );
        drop(item);
        journal.finish(result.is_ok());
        result
    })
}

fn changed() -> Refusal {
    refuse("request-invalid", "Destination folder changed")
}

enum Progress {
    Created(u64),
    More,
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
    stage: Option<OwnedFd>,
    log: Option<File>,
}
impl Stage {
    fn new(ancestor: String, parent: OwnedFd) -> Result<Self, Refusal> {
        let mut nonce = [0; 16];
        getrandom(&mut nonce)?;
        Ok(Self {
            ancestor,
            parent,
            temp: format!("{STAGE}{}", data_encoding::HEXLOWER.encode(&nonce)),
            stage: None,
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
        self.log = Some(File::create_new(path.with_extension("items")).map_err(io)?);
        Ok(Journal { record, path })
    }

    fn prepare(&mut self, live: &OwnedFd) -> Result<Option<u64>, Refusal> {
        let parent = open_beneath(live, &self.ancestor, DIR, 0)?;
        if smart_file::identity(&parent)? != smart_file::identity(&self.parent)? {
            return Err(changed());
        }
        let Some(stage) = &self.stage else {
            mkdir_mode(&parent, &self.temp, 0o700)?;
            let dir = open_beneath(&parent, &self.temp, DIR, 0)?;
            let info = cleanup::private(&dir)?;
            nix::unistd::fsync(&parent).map_err(errno)?;
            self.stage = Some(dir);
            return Ok(Some(info.st_ino));
        };
        let current = open_beneath(&parent, &self.temp, DIR, 0)?;
        if smart_file::identity(stage)? != smart_file::identity(&current)? {
            return Err(changed());
        }
        cleanup::private(stage)?;
        Ok(None)
    }

    fn publish(&self, top: &str, job: &Job) -> Result<(), Refusal> {
        let stage = self.stage.as_ref().ok_or_else(changed)?;
        let parent = &self.parent;
        nix::unistd::fsync(stage).map_err(errno)?;
        job.check()?;
        rename(stage, "item", parent, top)?;
        unlink_at(parent, &self.temp, true)?;
        nix::unistd::fsync(parent).map_err(errno)?;
        Ok(())
    }
}

struct Item {
    path: String,
    tree: Stage,
    missing: Vec<(String, u32)>,
    source: OwnedFd,
    name: String,
    stack: Vec<Work>,
    ready: bool,
}

impl Item {
    fn new(path: &str, live: &OwnedFd, snapshot: &OwnedFd) -> Result<Self, Refusal> {
        let (prefix, name) = parent_and_name(path)?;
        let mut parent = open_beneath(live, "", DIR, 0)?;
        let mut source = open_beneath(snapshot, "", DIR, 0)?;
        let mut existing = Vec::new();
        let mut missing = Vec::new();
        for part in components(&prefix)? {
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
            missing.push((part.to_owned(), fstat(&source)?.st_mode));
        }
        if missing.len() > 128 {
            return Err(refuse("request-invalid", "folder nesting too deep"));
        }
        Ok(Self {
            path: path.to_owned(),
            tree: Stage::new(existing.join("/"), parent)?,
            missing,
            source,
            name,
            stack: Vec::new(),
            ready: false,
        })
    }

    fn step(&mut self, live: &OwnedFd, job: &Job) -> Result<Progress, Refusal> {
        job.check()?;
        if let Some(ino) = self.tree.prepare(live)? {
            return Ok(Progress::Created(ino));
        }
        let parent = &self.tree.parent;
        let stage = self.tree.stage.as_ref().ok_or_else(changed)?;
        if self.ready {
            let (top, restored) = if let Some((top, _)) = self.missing.first() {
                (top.clone(), self.path.clone())
            } else {
                readable(parent, &self.name)?;
                let free = free_name(parent, &self.name)?;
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
        if self.stack.is_empty() {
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
                Work::Begin { out, index } => {
                    let dest = if index == 0 {
                        "item"
                    } else if index == self.missing.len() {
                        &self.name
                    } else {
                        &self.missing[index].0
                    };
                    if let Some((_, mode)) = self.missing.get(index) {
                        let child = create_dir(&out, dest, *mode, log)?;
                        self.stack
                            .push(Work::Seal(child.try_clone().map_err(io)?, *mode));
                        self.stack.push(Work::Begin {
                            out: child,
                            index: index + 1,
                        });
                    } else {
                        let existing = self.missing.is_empty().then_some(parent);
                        self.stack.push(
                            start(&self.source, &self.name, &out, dest, existing, job, log)?
                                .ok_or_else(|| {
                                    refuse(
                                        "request-invalid",
                                        "only files and folders can be restored",
                                    )
                                })?,
                        );
                    }
                }
                Work::Visit {
                    source,
                    mut entries,
                    out,
                    existing,
                    mode,
                } => {
                    let Some(entry) = entries.next() else {
                        self.stack.push(Work::Seal(out, mode));
                        continue;
                    };
                    let entry = entry.map_err(|e| io(e.into()))?;
                    let name = entry
                        .file_name()
                        .to_str()
                        .map_err(|_| refuse("request-invalid", "invalid file name"))?;
                    let child = if matches!(name, "." | "..")
                        || hidden(true, name)
                        || name.starts_with(UPLOAD_PREFIX)
                        || name.starts_with(STAGE)
                    {
                        None
                    } else {
                        start(&source, name, &out, name, existing.as_ref(), job, log)?
                    };
                    self.stack.push(Work::Visit {
                        source,
                        entries,
                        out,
                        existing,
                        mode,
                    });
                    if let Some(child) = child {
                        if self.stack.len() > 128 {
                            return Err(refuse("request-invalid", "folder nesting too deep"));
                        }
                        self.stack.push(child);
                    }
                }
                Work::Seal(dir, mode) => {
                    let mask = fstat(&dir)?.st_mode & mode & 0o770;
                    nix::sys::stat::fchmod(&dir, Mode::from_bits_truncate(mask)).map_err(errno)?;
                    nix::unistd::fsync(&dir).map_err(errno)?;
                }
                Work::Copy {
                    mut source,
                    mut output,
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
                    output.sync_all().map_err(io)?;
                    if left == 0 {
                        job.copied();
                    } else {
                        self.stack.push(Work::Copy {
                            source,
                            output,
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
        Ok(Progress::More)
    }
}

enum Work {
    Begin {
        out: OwnedFd,
        index: usize,
    },
    Visit {
        source: OwnedFd,
        entries: rustix::fs::Dir,
        out: OwnedFd,
        existing: Option<OwnedFd>,
        mode: u32,
    },
    Seal(OwnedFd, u32),
    Copy {
        source: File,
        output: File,
        left: u64,
    },
}

fn create_dir(parent: &OwnedFd, name: &str, mode: u32, log: &mut File) -> Result<OwnedFd, Refusal> {
    mkdir_mode(parent, name, 0o700 | (mode & 0o070))?;
    let dir = open_beneath(parent, name, DIR, 0)?;
    cleanup::remember(log, parent, &dir)?;
    Ok(dir)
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
    let current = existing.map(|fd| readable(fd, name)).transpose()?.flatten();
    if is_file(&st) {
        let size = st.st_size as u64;
        job.admit(out, size)?;
        let source = open_beneath(from, name, libc::O_RDONLY | libc::O_NOFOLLOW, 0)?;
        let fd = open_beneath(
            out,
            dest,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            st.st_mode & 0o660,
        )?;
        cleanup::remember(log, out, &fd)?;
        Ok(Some(Work::Copy {
            source: source.into(),
            output: fd.into(),
            left: size,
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
            source,
            entries,
            out: create_dir(out, dest, st.st_mode, log)?,
            existing,
            mode: st.st_mode,
        }))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
