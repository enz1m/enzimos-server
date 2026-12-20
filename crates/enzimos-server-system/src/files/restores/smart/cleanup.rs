//! Journal the random private directory before creating it. A crash before
//! the inode is recorded can leave only an empty directory. Never sweep a
//! share by prefix, or recursively remove an unverified replacement.
use super::*;
use std::path::Path;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Record {
    folder: String,
    volume: String,
    uid: String,
    account: String,
    ancestor: String,
    temp: String,
    pub(super) inode: Option<u64>,
}

pub(super) fn private(dir: &OwnedFd) -> Result<libc::stat, Refusal> {
    let info = fstat(dir)?;
    if info.st_uid != nix::unistd::geteuid().as_raw() || info.st_mode & 0o077 != 0 {
        return Err(changed());
    }
    Ok(info)
}

impl Record {
    pub(super) fn new(target: &smart_file::Target<'_>, item: &Item) -> Self {
        Self {
            folder: target.folder.id.clone(),
            volume: target.folder.subvolume_uuid.clone(),
            uid: target.uid.into(),
            account: target.account.into(),
            ancestor: item.ancestor.clone(),
            temp: item.temp.clone(),
            inode: None,
        }
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), Refusal> {
        crate::storage::state::write(path, self)
    }

    pub(super) fn clean(
        &self,
        target: &smart_file::Target<'_>,
        pinned: Option<&OwnedFd>,
    ) -> Result<(), Refusal> {
        let cleanup = smart_file::Target {
            cancelled: Arc::default(),
            ..*target
        };
        cleanup.editor(
            |root, ()| {
                let parent = match pinned {
                    Some(fd) => {
                        if smart_file::identity(fd)?.0 != smart_file::identity(&root)?.0 {
                            return Err(changed());
                        }
                        fd.try_clone().map_err(io)?
                    }
                    None => open_beneath(&root, &self.ancestor, DIR, 0)?,
                };
                self.batch(&parent)
            },
            |turn| {
                while !turn(())? {}
                Ok(())
            },
        )
    }

    fn batch(&self, parent: &OwnedFd) -> Result<bool, Refusal> {
        let dir = match open_beneath(parent, &self.temp, DIR, 0) {
            Err(Refusal("not-found", _)) => return Ok(true),
            other => other?,
        };
        let info = private(&dir)?;
        if let Some(inode) = self.inode {
            if info.st_ino != inode {
                return Err(changed());
            }
            let mut left = BATCH;
            if !empty(&dir, &mut left, 0)? {
                return Ok(false);
            }
        }
        let current = stat_at(parent, &self.temp)?;
        if current.st_dev != info.st_dev || current.st_ino != info.st_ino {
            return Err(changed());
        }
        unlink_at(parent, &self.temp, true)?;
        nix::unistd::fsync(parent).map_err(errno)?;
        Ok(true)
    }
}

fn empty(dir: &OwnedFd, left: &mut usize, depth: usize) -> Result<bool, Refusal> {
    if depth > 130 {
        return Err(changed());
    }
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        let name = entry.file_name().to_str().map_err(|_| changed())?;
        if matches!(name, "." | "..") {
            continue;
        }
        if *left == 0 {
            return Ok(false);
        }
        let folder = is_dir(&stat_at(dir, name)?);
        if folder {
            let child = open_beneath(dir, name, DIR, 0)?;
            if fstat(&child)?.st_mode & 0o700 != 0o700 {
                nix::sys::stat::fchmod(&child, Mode::S_IRWXU).map_err(errno)?;
                *left -= 1;
            }
            if !empty(&child, left, depth + 1)? || *left == 0 {
                return Ok(false);
            }
        }
        unlink_at(dir, name, folder)?;
        *left -= 1;
    }
    Ok(true)
}

pub fn recover_staged_restores(state: &StateFiles) {
    let Ok(records) = std::fs::read_dir(state.restore_journal()) else {
        return;
    };
    // Take the inventory before accepting jobs. Long cleanups must not
    // delay service registration or include newly started restores.
    let pending: Vec<_> = records.flatten().collect();
    if !pending.is_empty() {
        std::thread::spawn(move || recover(pending));
    }
}

fn recover(pending: Vec<std::fs::DirEntry>) {
    let Ok(sources) = readiness::backup_sources() else {
        return;
    };
    for entry in pending {
        let path = entry.path();
        let Some(record) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Record>(&b).ok())
        else {
            continue;
        };
        if entry.file_name() != record.temp.as_str() || !record.temp.starts_with(STAGE) {
            continue;
        }
        let Some((folder, root)) = sources
            .iter()
            .find(|(f, _)| f.id == record.folder && f.subvolume_uuid == record.volume)
        else {
            continue;
        };
        let target = smart_file::Target {
            folder,
            root,
            uid: &record.uid,
            account: &record.account,
            relative: "",
            cancelled: Arc::default(),
        };
        match record.clean(&target, None) {
            Ok(()) => {
                let _ = std::fs::remove_file(path);
            }
            Err(e) => tracing::warn!(reason=%e.1,"Smart restore cleanup deferred"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{begin, directory};
    use super::*;
    use std::fs;

    fn recorded(item: &Item) -> Record {
        Record {
            folder: "folder".into(),
            volume: "volume".into(),
            uid: "uid".into(),
            account: "editor".into(),
            ancestor: item.ancestor.clone(),
            temp: item.temp.clone(),
            inode: Some(fstat(item.stage.as_ref().unwrap()).unwrap().st_ino),
        }
    }

    #[test]
    fn cancelled_tree_can_be_discarded_in_batches_after_restart() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        let journal = tempfile::tempdir().unwrap();
        let path = "photos/year/trip";
        fs::create_dir_all(source.path().join(path)).unwrap();
        for i in 0..45 {
            fs::write(source.path().join(path).join(i.to_string()), b"photo").unwrap();
        }
        let job = Job::default();
        let mut item = begin(path, &live, &snapshot, &job);
        let record = recorded(&item);
        let file = journal.path().join(&item.temp);
        record.save(&file).unwrap();
        while !item.ready {
            item.step(&live, &job).unwrap();
        }
        job.cancelled.store(true, Relaxed);
        assert!(item.step(&live, &job).is_err());
        assert!(!dest.path().join("photos").exists());
        drop(item);
        let recovered: Record = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        let mut batches = 1;
        while !recovered.batch(&live).unwrap() {
            batches += 1;
            assert!(batches < 20);
        }
        assert!(batches > 1);
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
        assert!(recovered.batch(&live).unwrap());
    }

    #[test]
    fn cleanup_preserves_replacements_and_does_not_follow_links() {
        let (_source, snapshot) = directory();
        let (dest, live) = directory();
        let job = Job::default();
        let item = begin("file", &live, &snapshot, &job);
        let record = recorded(&item);
        let stage = dest.path().join(&item.temp);
        let other = dest.path().join("other");
        fs::rename(&stage, &other).unwrap();
        mkdir_mode(&live, &item.temp, 0o700).unwrap();
        fs::write(stage.join("keep"), b"safe").unwrap();
        assert!(record.batch(&live).is_err());
        assert_eq!(fs::read(stage.join("keep")).unwrap(), b"safe");
        fs::rename(&stage, dest.path().join("keep")).unwrap();
        fs::rename(&other, &stage).unwrap();
        std::os::unix::fs::symlink(dest.path().join("keep"), stage.join("link")).unwrap();
        assert!(record.batch(&live).unwrap());
        assert_eq!(fs::read(dest.path().join("keep/keep")).unwrap(), b"safe");
    }
}
