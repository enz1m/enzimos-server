//! Keep the payload anonymous across writer turns. Only the final turn builds
//! the private directory tree and renames it into the live share.
use super::*;
use crate::storage::smart_pools::writers::admission::MAX_PAYLOAD;
use std::fs::File;
use std::io::{Read, Write};

pub(super) fn restore(
    live: &Place,
    from: &Place,
    folder: &Folder,
    account: &str,
    job: &Job,
) -> Result<Value, Refusal> {
    restore_paths(job, |path| {
        let target = smart_file::Target {
            folder,
            uid: &job.uid,
            account,
            root: &live.share.path,
            relative: path,
            cancelled: job.cancelled.clone(),
        };
        let mut item = Item::new(path)?;
        target.editor(
            |root, ()| {
                job.check()?;
                if smart_file::identity(&root)? != smart_file::identity(&live.root)? {
                    return Err(refuse("request-invalid", "Share changed"));
                }
                item.step(&root, &from.root, job)
            },
            |turn| loop {
                job.check()?;
                if let Some(name) = turn(())? {
                    return Ok(name);
                }
            },
        )
    })
}

struct Item {
    parent: String,
    name: String,
    staged: Option<(OwnedFd, Node)>,
    ready: bool,
}

impl Item {
    fn new(path: &str) -> Result<Self, Refusal> {
        let (parent, name) = parent_and_name(path)?;
        Ok(Self {
            parent,
            name,
            staged: None,
            ready: false,
        })
    }

    fn step(
        &mut self,
        live: &OwnedFd,
        snapshot: &OwnedFd,
        job: &Job,
    ) -> Result<Option<String>, Refusal> {
        job.check()?;
        if self.staged.is_none() {
            let from = open_beneath(
                snapshot,
                &self.parent,
                libc::O_DIRECTORY | libc::O_RDONLY,
                0,
            )?;
            let dir = ensure_dirs(live, snapshot, &self.parent)?;
            let mut count = 0;
            let tree = Node::prepare(&from, &self.name, &dir, Some(&dir), job, &mut count)?
                .ok_or_else(|| {
                    refuse("request-invalid", "only files and folders can be restored")
                })?;
            self.staged = Some((dir, tree));
        }
        let (original, tree) = self.staged.as_mut().unwrap();
        let dir = open_beneath(live, &self.parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        if smart_file::identity(original)? != smart_file::identity(&dir)? {
            return Err(refuse("request-invalid", "Destination folder changed"));
        }
        if !self.ready {
            let mut budget = MAX_PAYLOAD;
            self.ready = tree.fill(&dir, job, &mut budget)?;
            // The final link and rename get their own admission and metadata budget.
            return Ok(None);
        }
        // Recheck the live name even when a sibling appeared during the copy.
        readable(&dir, &self.name)?;
        let free = free_name(&dir, &self.name)?;
        publish(&dir, &free, |stage| {
            tree.link(stage, "item", job)?;
            job.check()
        })?;
        Ok(Some(if self.parent.is_empty() {
            free
        } else {
            format!("{}/{free}", self.parent)
        }))
    }
}

enum Node {
    Folder(u32, Vec<(String, Node)>),
    File {
        source: File,
        output: File,
        left: u64,
    },
}

impl Node {
    fn prepare(
        from: &OwnedFd,
        name: &str,
        dir: &OwnedFd,
        existing: Option<&OwnedFd>,
        job: &Job,
        count: &mut usize,
    ) -> Result<Option<Self>, Refusal> {
        job.check()?;
        *count += 1;
        if *count > 16 {
            return Err(refuse(
                "request-invalid",
                "Smart folder restores allow 16 entries per tree. Select smaller groups or use SMB Previous Versions.",
            ));
        }
        let st = stat_at(from, name)?;
        let current = existing.map(|fd| readable(fd, name)).transpose()?.flatten();
        if is_file(&st) {
            let size = st.st_size as u64;
            job.admit(dir, size)?;
            let source = open_beneath(from, name, libc::O_RDONLY | libc::O_NOFOLLOW, 0)?;
            return Ok(Some(Self::File {
                source: source.into(),
                output: smart_file::anonymous(dir, st.st_mode)?,
                left: size,
            }));
        }
        if !is_dir(&st) {
            return Ok(None);
        }
        job.admit(dir, 0)?;
        let child = match (existing, current) {
            (Some(fd), Some(info)) if is_dir(&info) => Some(open_beneath(
                fd,
                name,
                libc::O_DIRECTORY | libc::O_RDONLY,
                0,
            )?),
            _ => None,
        };
        let source = open_beneath(from, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        let mut children = Vec::new();
        for entry in rustix::fs::Dir::read_from(&source).map_err(|e| io(e.into()))? {
            let entry = entry.map_err(|e| io(e.into()))?;
            let inner = entry
                .file_name()
                .to_str()
                .map_err(|_| refuse("request-invalid", "invalid file name"))?;
            if matches!(inner, "." | "..")
                || hidden(true, inner)
                || inner.starts_with(UPLOAD_PREFIX)
                || inner.starts_with(STAGE)
            {
                continue;
            }
            if let Some(node) = Self::prepare(&source, inner, dir, child.as_ref(), job, count)? {
                children.push((inner.to_owned(), node));
            }
        }
        Ok(Some(Self::Folder(st.st_mode, children)))
    }

    fn fill(&mut self, dir: &OwnedFd, job: &Job, budget: &mut usize) -> Result<bool, Refusal> {
        match self {
            Self::Folder(_, children) => {
                for (_, node) in children {
                    if !node.fill(dir, job, budget)? {
                        return Ok(false);
                    }
                }
            }
            Self::File {
                source,
                output,
                left,
            } => {
                if *left == 0 {
                    return Ok(true);
                }
                let mut buf = vec![0; (*left).min(1024 * 1024) as usize];
                while *left > 0 && *budget > 0 {
                    job.check()?;
                    let n = buf.len().min(*budget).min(*left as usize);
                    source.read_exact(&mut buf[..n]).map_err(io)?;
                    job.chunk(dir, n as u64)?;
                    output.write_all(&buf[..n]).map_err(io)?;
                    *budget -= n;
                    *left -= n as u64;
                }
                output.sync_all().map_err(io)?;
                if *left > 0 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn link(&self, dir: &OwnedFd, name: &str, job: &Job) -> Result<(), Refusal> {
        job.check()?;
        match self {
            Self::File { output, .. } => {
                rustix::fs::linkat(output, "", dir, name, rustix::fs::AtFlags::EMPTY_PATH)
                    .map_err(|e| io(e.into()))?;
                job.copied();
            }
            Self::Folder(mode, children) => {
                mkdir_mode(dir, name, 0o700 | (mode & 0o070))?;
                let child = open_beneath(dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                for (inner, node) in children {
                    node.link(&child, inner, job)?;
                }
                let mask = fstat(&child)?.st_mode & mode & 0o770;
                nix::sys::stat::fchmod(&child, Mode::from_bits_truncate(mask)).map_err(errno)?;
                nix::unistd::fsync(&child).map_err(errno)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn directory() -> (tempfile::TempDir, OwnedFd) {
        let temp = tempfile::tempdir().unwrap();
        let fd = open_root(temp.path().to_str().unwrap()).unwrap();
        (temp, fd)
    }

    #[test]
    fn large_file_uses_bounded_turns_and_never_replaces_a_late_collision() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::create_dir(source.path().join("album")).unwrap();
        let data = vec![42; 2 * MAX_PAYLOAD + 3];
        let path = "album/video.mp4";
        fs::write(source.path().join(path), &data).unwrap();
        let mut item = Item::new(path).unwrap();
        let job = Job::default();
        for bytes in [MAX_PAYLOAD, 2 * MAX_PAYLOAD, data.len()] {
            assert!(item.step(&live, &snapshot, &job).unwrap().is_none());
            assert_eq!(job.bytes.load(Relaxed), bytes as u64);
            assert_eq!(fs::read_dir(dest.path().join("album")).unwrap().count(), 0);
        }
        fs::write(dest.path().join(path), b"new").unwrap();
        let restored = item.step(&live, &snapshot, &job).unwrap().unwrap();
        assert_eq!(restored, "album/video (2).mp4");
        assert_eq!(fs::read(dest.path().join(restored)).unwrap(), data);
        assert_eq!(fs::read(dest.path().join(path)).unwrap(), b"new");
        assert_eq!(job.files.load(Relaxed), 1);
    }

    #[test]
    fn folder_shares_one_budget_and_preserves_empty_entries() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::create_dir_all(source.path().join("photos/empty")).unwrap();
        fs::write(source.path().join("photos/blank"), b"").unwrap();
        for name in ["one", "two"] {
            fs::write(
                source.path().join("photos").join(name),
                vec![3; MAX_PAYLOAD / 2 + 1],
            )
            .unwrap();
        }
        std::os::unix::fs::symlink("one", source.path().join("photos/link")).unwrap();
        let job = Job::default();
        let mut item = Item::new("photos").unwrap();
        assert!(item.step(&live, &snapshot, &job).unwrap().is_none());
        assert_eq!(job.bytes.load(Relaxed), MAX_PAYLOAD as u64);
        assert!(item.step(&live, &snapshot, &job).unwrap().is_none());
        assert!(!dest.path().join("photos").exists());
        assert_eq!(
            item.step(&live, &snapshot, &job).unwrap().as_deref(),
            Some("photos")
        );
        assert_eq!(job.files.load(Relaxed), 3);
        assert!(dest.path().join("photos/empty").is_dir());
        assert!(dest.path().join("photos/blank").is_file());
        assert_eq!(fs::read_dir(dest.path().join("photos")).unwrap().count(), 4);
        for name in ["one", "two"] {
            assert_eq!(
                fs::read(dest.path().join("photos").join(name)).unwrap(),
                vec![3; MAX_PAYLOAD / 2 + 1]
            );
        }
    }

    #[test]
    fn cancellation_and_parent_replacement_discard_unpublished_bytes() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::create_dir(source.path().join("docs")).unwrap();
        fs::write(source.path().join("docs/file"), b"private").unwrap();
        for cancel in [true, false] {
            let job = Job::default();
            let mut item = Item::new("docs/file").unwrap();
            assert!(item.step(&live, &snapshot, &job).unwrap().is_none());
            if cancel {
                job.cancelled.store(true, Relaxed);
            } else {
                fs::rename(dest.path().join("docs"), dest.path().join("old")).unwrap();
                fs::create_dir(dest.path().join("docs")).unwrap();
            }
            assert!(item.step(&live, &snapshot, &job).is_err());
            drop(item);
            assert!(!dest.path().join("docs/file").exists());
            assert!(!dest.path().join("old/file").exists());
        }
    }

    #[test]
    fn tree_metadata_limit_is_independent_of_payload_size() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::create_dir(source.path().join("docs")).unwrap();
        for i in 0..16 {
            fs::write(source.path().join(format!("docs/{i}")), b"").unwrap();
        }
        let mut item = Item::new("docs").unwrap();
        assert!(item.step(&live, &snapshot, &Job::default()).is_err());
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
    }
}
