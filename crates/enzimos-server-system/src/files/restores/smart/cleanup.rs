//! Rollback runs as the service, even after an editor loses access. The
//! private journal pins the stage and each created entry by parent and inode.
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Record {
    folder: String,
    volume: String,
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

type Entries = BTreeSet<(u64, u64)>;

// The service opens this descriptor outside the share. Record each new
// inode before writing file data or populating a child directory.
pub(super) fn remember(log: &mut File, parent: &OwnedFd, child: &OwnedFd) -> Result<(), Refusal> {
    let mut pair = [0; 16];
    pair[..8].copy_from_slice(&fstat(parent)?.st_ino.to_le_bytes());
    pair[8..].copy_from_slice(&fstat(child)?.st_ino.to_le_bytes());
    log.write_all(&pair)
        .and_then(|_| log.sync_data())
        .map_err(io)
}

fn entries(path: &Path) -> Result<Entries, Refusal> {
    let bytes = match std::fs::read(path.with_extension("items")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Entries::new()),
        Err(e) => return Err(io(e)),
    };
    Ok(bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|pair| {
            (
                u64::from_le_bytes(pair[..8].try_into().unwrap()),
                u64::from_le_bytes(pair[8..].try_into().unwrap()),
            )
        })
        .collect())
}

pub(super) fn forget(path: &Path) {
    let _ = std::fs::remove_file(path.with_extension("items"));
    let _ = std::fs::remove_file(path);
}

impl Record {
    pub(super) fn new(target: &smart_file::Target<'_>, item: &Stage) -> Self {
        Self {
            folder: target.folder.id.clone(),
            volume: target.folder.subvolume_uuid.clone(),
            ancestor: item.ancestor.clone(),
            temp: item.temp.clone(),
            inode: None,
        }
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), Refusal> {
        crate::storage::state::write(path, self)
    }

    pub(super) fn clean(&self, path: &Path) -> Result<(), Refusal> {
        let owned = entries(path)?;
        while !crate::storage::smart_pools::writers::cleanup_restore(
            &self.folder,
            &self.volume,
            |root, admit| {
                let parent = open(
                    &root,
                    if self.ancestor.is_empty() {
                        "."
                    } else {
                        &self.ancestor
                    },
                    true,
                )?;
                self.batch(&parent, &owned, admit)
            },
        )? {}
        Ok(())
    }

    fn batch(
        &self,
        parent: &OwnedFd,
        owned: &Entries,
        admit: &dyn Fn(&[&File]) -> Result<(), Refusal>,
    ) -> Result<bool, Refusal> {
        let dir = match open(parent, &self.temp, true) {
            Err(Refusal("not-found", _)) => return Ok(true),
            other => other?,
        };
        let info = fstat(&dir)?;
        if info.st_mode & 0o077 != 0
            || info.st_ino == 256
            || self.inode.is_some_and(|ino| ino != info.st_ino)
        {
            return Err(changed());
        }
        let mut batch = Vec::new();
        // An interrupted mkdir before the inode was recorded permits only
        // rmdir of the empty stage, never traversal of its contents.
        if self.inode.is_some() {
            collect(&dir, owned, &mut batch, 0)?;
        }
        let done = batch.len() < BATCH;
        if done {
            batch.push(Removal::new(parent, &self.temp, dir, true)?);
        }
        admit(&batch.iter().map(|r| &r.file).collect::<Vec<_>>())?;
        for entry in batch {
            entry.remove()?;
        }
        if done {
            nix::unistd::fsync(parent).map_err(errno)?;
        }
        Ok(done)
    }
}

fn open(parent: &OwnedFd, name: &str, folder: bool) -> Result<OwnedFd, Refusal> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    openat2(
        parent,
        name,
        if folder {
            flags | OFlags::DIRECTORY
        } else {
            flags
        },
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(|e| io(e.into()))
}

struct Removal {
    parent: OwnedFd,
    name: String,
    file: File,
    folder: bool,
}

impl Removal {
    fn new(parent: &OwnedFd, name: &str, fd: OwnedFd, folder: bool) -> Result<Self, Refusal> {
        Ok(Self {
            parent: parent.try_clone().map_err(io)?,
            name: name.into(),
            file: fd.into(),
            folder,
        })
    }
    fn remove(self) -> Result<(), Refusal> {
        use std::os::unix::fs::MetadataExt;
        let current = stat_at(&self.parent, &self.name)?;
        let info = self.file.metadata().map_err(io)?;
        if current.st_dev != info.dev() || current.st_ino != info.ino() {
            return Err(changed());
        }
        unlink_at(&self.parent, &self.name, self.folder)
    }
}

fn collect(
    dir: &OwnedFd,
    owned: &Entries,
    batch: &mut Vec<Removal>,
    depth: usize,
) -> Result<(), Refusal> {
    if depth > 130 {
        return Err(changed());
    }
    let parent = fstat(dir)?;
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        if batch.len() == BATCH {
            break;
        }
        let entry = entry.map_err(|e| io(e.into()))?;
        let name = entry.file_name().to_str().map_err(|_| changed())?;
        if matches!(name, "." | "..") {
            continue;
        }
        let info = stat_at(dir, name)?;
        let folder = is_dir(&info);
        if (!folder && !is_file(&info))
            || info.st_ino == 256
            || info.st_dev != parent.st_dev
            || !owned.contains(&(parent.st_ino, info.st_ino))
        {
            return Err(changed());
        }
        let child = open(dir, name, folder)?;
        let pinned = fstat(&child)?;
        if pinned.st_ino != info.st_ino || pinned.st_dev != info.st_dev {
            return Err(changed());
        }
        if folder {
            collect(&child, owned, batch, depth + 1)?;
            if batch.len() == BATCH {
                break;
            }
        }
        batch.push(Removal::new(dir, name, child, folder)?);
    }
    Ok(())
}

pub fn recover_staged_restores(state: &StateFiles) {
    let Ok(records) = std::fs::read_dir(state.restore_journal()) else {
        return;
    };
    let pending: Vec<_> = records
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_none())
        .collect();
    if !pending.is_empty() {
        std::thread::spawn(move || {
            for path in pending {
                let Some(record) = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Record>(&b).ok())
                else {
                    continue;
                };
                if path.file_name() != Some(record.temp.as_ref()) || !record.temp.starts_with(STAGE)
                {
                    continue;
                }
                match record.clean(&path) {
                    Ok(()) => forget(&path),
                    Err(e) => tracing::warn!(reason=%e.1,"Smart restore cleanup deferred"),
                }
            }
        });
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
            ancestor: item.tree.ancestor.clone(),
            temp: item.tree.temp.clone(),
            inode: Some(fstat(item.tree.stage.as_ref().unwrap()).unwrap().st_ino),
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
        let file = journal.path().join(&item.tree.temp);
        record.save(&file).unwrap();
        item.tree.log = Some(File::create_new(file.with_extension("items")).unwrap());
        while !item.ready {
            item.step(&live, &job).unwrap();
        }
        job.cancelled.store(true, Relaxed);
        assert!(item.step(&live, &job).is_err());
        assert!(!dest.path().join("photos").exists());
        drop(item);
        let owned = entries(&file).unwrap();
        let recovered: Record = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        let mut batches = 1;
        while !recovered
            .batch(&live, &owned, &|items| {
                assert!((1..=BATCH).contains(&items.len()));
                Ok(())
            })
            .unwrap()
        {
            batches += 1;
            assert!(batches < 20);
        }
        assert!(batches > 1);
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
        assert!(
            recovered
                .batch(&live, &owned, &|items| {
                    assert!((1..=BATCH).contains(&items.len()));
                    Ok(())
                })
                .unwrap()
        );
    }

    #[test]
    fn cleanup_preserves_replacements_and_does_not_follow_links() {
        let (_source, snapshot) = directory();
        let (dest, live) = directory();
        let job = Job::default();
        let item = begin("file", &live, &snapshot, &job);
        let record = recorded(&item);
        let stage = dest.path().join(&item.tree.temp);
        let other = dest.path().join("other");
        fs::rename(&stage, &other).unwrap();
        mkdir_mode(&live, &item.tree.temp, 0o700).unwrap();
        fs::write(stage.join("keep"), b"safe").unwrap();
        assert!(record.batch(&live, &Entries::new(), &|_| panic!()).is_err());
        assert_eq!(fs::read(stage.join("keep")).unwrap(), b"safe");
        fs::rename(&stage, dest.path().join("keep")).unwrap();
        fs::rename(&other, &stage).unwrap();
        std::os::unix::fs::symlink(dest.path().join("keep"), stage.join("link")).unwrap();
        assert!(record.batch(&live, &Entries::new(), &|_| panic!()).is_err());
        assert_eq!(fs::read(dest.path().join("keep/keep")).unwrap(), b"safe");
    }

    #[test]
    fn moved_in_data_and_unadmitted_entries_survive_rollback() {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        let journal = tempfile::tempdir().unwrap();
        let path = journal.path().join("record");
        let job = Job::default();
        fs::create_dir(source.path().join("photos")).unwrap();
        fs::write(source.path().join("photos/a"), b"photo").unwrap();
        let mut item = begin("photos", &live, &snapshot, &job);
        item.tree.log = Some(File::create_new(path.with_extension("items")).unwrap());
        let record = recorded(&item);
        while !item.ready {
            item.step(&live, &job).unwrap();
        }
        let owned = entries(&path).unwrap();
        let tree = dest.path().join(&item.tree.temp).join("item");
        assert!(record.batch(&live, &owned, &|_| Err(changed())).is_err());
        assert_eq!(fs::read(tree.join("a")).unwrap(), b"photo");
        let foreign = dest.path().join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("keep"), b"keep").unwrap();
        fs::rename(&foreign, tree.join("moved")).unwrap();
        assert!(record.batch(&live, &owned, &|_| panic!()).is_err());
        assert_eq!(fs::read(tree.join("moved/keep")).unwrap(), b"keep");
        fs::rename(tree.join("moved"), foreign).unwrap();
        assert!(record.batch(&live, &owned, &|_| Ok(())).unwrap());
    }
}
