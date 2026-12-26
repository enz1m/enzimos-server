//! Rollback runs as the service, even after an editor loses access. The
//! private journal pins the stage and each created entry by parent and inode.
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

// Rollback reserves a separate, smaller set of deletions.
const BATCH: usize = 8;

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

#[derive(Default)]
struct Entries {
    pinned: BTreeSet<(u64, u64)>,
    pending: Option<Intent>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Intent {
    parent: u64,
    name: String,
    folder: bool,
    uid: u32,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Event {
    Creating(Intent),
    Created(u64),
}

fn append(log: &mut File, event: Event) -> Result<(), Refusal> {
    let mut line = serde_json::to_vec(&event).map_err(|_| changed())?;
    line.push(b'\n');
    log.write_all(&line)
        .and_then(|_| log.sync_data())
        .map_err(io)
}

fn intend(log: &mut File, parent: &OwnedFd, folder: bool) -> Result<String, Refusal> {
    let mut nonce = [0; 16];
    getrandom(&mut nonce)?;
    let name = format!("{STAGE}{}", data_encoding::HEXLOWER.encode(&nonce));
    append(
        log,
        Event::Creating(Intent {
            parent: fstat(parent)?.st_ino,
            name: name.clone(),
            folder,
            uid: nix::unistd::geteuid().as_raw(),
        }),
    )?;
    Ok(name)
}

// Only the editor creates entries, one at a time. Until the inode is
// durable the entry has a private random name and must remain empty.
pub(super) fn create(
    log: &mut File,
    parent: &OwnedFd,
    name: &str,
    folder: bool,
    mode: u32,
) -> Result<OwnedFd, Refusal> {
    let temp = intend(log, parent, folder)?;
    let child = if folder {
        mkdir_mode(parent, &temp, mode)?;
        open_beneath(parent, &temp, DIR, 0)?
    } else {
        open_beneath(
            parent,
            &temp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            mode,
        )?
    };
    append(log, Event::Created(fstat(&child)?.st_ino))?;
    rename(parent, &temp, parent, name)?;
    Ok(child)
}

fn entries(path: &Path) -> Result<Entries, Refusal> {
    use std::io::{BufRead, BufReader};
    let mut owned = Entries::default();
    let file = match File::open(path.with_extension("wal")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Older restores used fixed-width parent/inode pairs.
            match std::fs::read(path.with_extension("items")) {
                Ok(bytes) => {
                    for pair in bytes.as_chunks::<16>().0 {
                        owned.pinned.insert((
                            u64::from_le_bytes(pair[..8].try_into().unwrap()),
                            u64::from_le_bytes(pair[8..].try_into().unwrap()),
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(io(e)),
            }
            return Ok(owned);
        }
        Err(e) => return Err(io(e)),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        reader.read_until(b'\n', &mut line).map_err(io)?;
        // A torn final append cannot have authorized the next operation.
        if !line.ends_with(b"\n") {
            break;
        }
        match serde_json::from_slice(&line).map_err(|_| changed())? {
            Event::Creating(intent) if owned.pending.is_none() => owned.pending = Some(intent),
            Event::Created(ino) => {
                let intent = owned.pending.take().ok_or_else(changed)?;
                owned.pinned.insert((intent.parent, ino));
            }
            _ => return Err(changed()),
        }
    }
    Ok(owned)
}

pub(super) fn forget(path: &Path) {
    let _ = std::fs::remove_file(path.with_extension("wal"));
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
        if (!folder && !is_file(&info)) || info.st_ino == 256 || info.st_dev != parent.st_dev {
            return Err(changed());
        }
        let confirmed = owned.pinned.contains(&(parent.st_ino, info.st_ino));
        if !confirmed
            && !owned.pending.as_ref().is_some_and(|intent| {
                intent.parent == parent.st_ino
                    && intent.name == name
                    && intent.folder == folder
                    && intent.uid == info.st_uid
                    && (folder || (info.st_size == 0 && info.st_nlink == 1))
            })
        {
            return Err(changed());
        }
        let child = open(dir, name, folder)?;
        let pinned = fstat(&child)?;
        if pinned.st_ino != info.st_ino || pinned.st_dev != info.st_dev {
            return Err(changed());
        }
        // For an unconfirmed directory only rmdir is safe. Never descend.
        if folder && confirmed {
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
    fn restart_handles_intent_before_creation_and_before_inode_sync() {
        for folder in [false, true] {
            for created in [false, true] {
                let (_source, snapshot) = directory();
                let (dest, live) = directory();
                let journal = tempfile::tempdir().unwrap();
                let item = begin("file", &live, &snapshot, &Job::default());
                let record = recorded(&item);
                let path = journal.path().join(&record.temp);
                let mut log = File::create_new(path.with_extension("wal")).unwrap();
                let stage = item.tree.stage.as_ref().unwrap();
                let parent = create(&mut log, stage, "item", true, 0o770).unwrap();
                let temp = intend(&mut log, &parent, folder).unwrap();
                if created {
                    if folder {
                        mkdir_mode(&parent, &temp, 0o770).unwrap();
                    } else {
                        File::create_new(dest.path().join(&record.temp).join("item").join(temp))
                            .unwrap();
                    }
                    log.write_all(br#"{"Created":"#).unwrap();
                }
                drop((item, log, parent));
                let owned = entries(&path).unwrap();
                assert!(record.batch(&live, &owned, &|_| Ok(())).unwrap());
                assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn pending_creation_never_authorizes_removing_data() {
        for folder in [false, true] {
            let (_source, snapshot) = directory();
            let (dest, live) = directory();
            let journal = tempfile::tempdir().unwrap();
            let item = begin("file", &live, &snapshot, &Job::default());
            let record = recorded(&item);
            let path = journal.path().join(&record.temp);
            let mut log = File::create_new(path.with_extension("wal")).unwrap();
            let stage = item.tree.stage.as_ref().unwrap();
            let temp = intend(&mut log, stage, folder).unwrap();
            let mut foreign = dest.path().join(&record.temp).join(temp);
            if folder {
                fs::create_dir(&foreign).unwrap();
                foreign.push("keep");
            }
            fs::write(&foreign, b"preserve").unwrap();
            assert!(
                record
                    .batch(&live, &entries(&path).unwrap(), &|_| Ok(()))
                    .is_err()
            );
            assert_eq!(fs::read(foreign).unwrap(), b"preserve");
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
        item.tree.log = Some(File::create_new(file.with_extension("wal")).unwrap());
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
        assert!(
            record
                .batch(&live, &Entries::default(), &|_| panic!())
                .is_err()
        );
        assert_eq!(fs::read(stage.join("keep")).unwrap(), b"safe");
        fs::rename(&stage, dest.path().join("keep")).unwrap();
        fs::rename(&other, &stage).unwrap();
        std::os::unix::fs::symlink(dest.path().join("keep"), stage.join("link")).unwrap();
        assert!(
            record
                .batch(&live, &Entries::default(), &|_| panic!())
                .is_err()
        );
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
        item.tree.log = Some(File::create_new(path.with_extension("wal")).unwrap());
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
