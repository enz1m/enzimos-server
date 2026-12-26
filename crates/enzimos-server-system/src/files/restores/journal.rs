//! Working folders belong to the service, so whoever restores can't remove one
//! that a crash left behind. The journal finds them again.
use super::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};

pub(super) struct Journal {
    path: PathBuf,
    root: PathBuf,
    file: std::fs::File,
}

/// Where the restore writes. Followed by one `Folder` per working folder.
#[derive(serde::Serialize, serde::Deserialize)]
struct Share {
    root: PathBuf,
    /// Another file system may be mounted here later, or none.
    filesystem: u64,
    /// Id and volume of a Smart folder.
    smart: Option<(String, String)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Folder {
    parent: String,
    name: String,
    inode: u64,
}

fn location(dir: &OwnedFd) -> Result<PathBuf, Refusal> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd())).map_err(io)
}

fn filesystem(dir: &OwnedFd) -> Result<u64, Refusal> {
    Ok(rustix::fs::fstatvfs(dir).map_err(|e| io(e.into()))?.f_fsid)
}

impl Journal {
    pub(super) fn new(state: &StateFiles, id: &str, live: &Place) -> Result<Self, Refusal> {
        let path = journals(state).join(id);
        let root = location(&live.root)?;
        let smart = live.share.history.as_ref();
        let share = Share {
            root: root.clone(),
            filesystem: filesystem(&live.root)?,
            smart: smart.map(|(_, f)| (f.id.clone(), f.subvolume_uuid.clone())),
        };
        crate::storage::state::write(&path, &share)?;
        let file = std::fs::OpenOptions::new().append(true).open(&path);
        Ok(Self {
            file: file.map_err(io)?,
            path,
            root,
        })
    }

    pub(super) fn note(
        &self,
        parent: &OwnedFd,
        name: &str,
        outer: &OwnedFd,
    ) -> Result<(), Refusal> {
        let gone = || refuse("not-found", "The folder was moved.");
        let parent = location(parent)?;
        let parent = parent.strip_prefix(&self.root).map_err(|_| gone())?;
        let line = json!(Folder {
            parent: parent.to_str().ok_or_else(gone)?.into(),
            name: name.into(),
            inode: fstat(outer)?.st_ino,
        });
        (&self.file)
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|_| self.file.sync_data())
            .map_err(io)
    }

    /// Remove what a failed step left. Otherwise the next start tries again.
    pub(super) fn finish(&self) {
        if let Err(e) = clean(&self.path) {
            tracing::warn!(reason=%e.1,"restore folder not removed yet");
        }
    }
}

fn journals(state: &StateFiles) -> PathBuf {
    state.restore_journal().with_file_name("restore-work")
}

fn clean(path: &Path) -> Result<(), Refusal> {
    let bytes = std::fs::read(path).map_err(io)?;
    let mut header = serde_json::Deserializer::from_slice(&bytes).into_iter::<Share>();
    let Some(Ok(share)) = header.next() else {
        return set_aside(path);
    };
    let entries = &bytes[header.byte_offset()..];
    let root = open_root(share.root.to_str().unwrap_or_default())?;
    if filesystem(&root)? != share.filesystem {
        return Err(refuse("pool-not-mounted", "restored folder not mounted"));
    }
    let (mut damaged, mut failed) = (false, Ok(()));
    for line in entries.split_inclusive(|b| *b == b'\n') {
        // A torn last line was never acted on.
        if line == b"\n" || !line.ends_with(b"\n") {
            continue;
        }
        match serde_json::from_slice::<Folder>(line) {
            Ok(folder) => failed = failed.and(folder.clean(&root, share.smart.as_ref())),
            Err(_) => damaged = true,
        }
    }
    failed?;
    if damaged {
        return set_aside(path);
    }
    std::fs::remove_file(path).map_err(io)
}

/// Keep a record nobody can read, but don't try it again.
fn set_aside(path: &Path) -> Result<(), Refusal> {
    tracing::warn!(path=%path.display(),"damaged restore record set aside");
    std::fs::rename(path, path.with_extension("damaged")).map_err(io)
}

const DIR: i32 = libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW;

impl Folder {
    /// The parent and the working folder, if that is still there.
    fn find(&self, root: &OwnedFd) -> Result<Option<(OwnedFd, OwnedFd)>, Refusal> {
        let open = || {
            let parent = open_beneath(root, &self.parent, DIR, 0)?;
            let outer = open_beneath(&parent, &self.name, DIR, 0)?;
            Ok((parent, outer))
        };
        let (parent, outer) = match open() {
            Err(Refusal("not-found", _)) => return Ok(None),
            other => other?,
        };
        let st = fstat(&outer)?;
        let service = nix::unistd::geteuid().as_raw();
        let ours = st.st_ino == self.inode && st.st_uid == service && st.st_mode & 0o077 == 0;
        Ok(ours.then_some((parent, outer)))
    }

    fn clean(&self, root: &OwnedFd, smart: Option<&(String, String)>) -> Result<(), Refusal> {
        // Most are long gone. Find out before taking a writer turn.
        let Some(found) = self.find(root)? else {
            return Ok(());
        };
        let Some((id, volume)) = smart else {
            return self.remove(found);
        };
        let remove = |root: OwnedFd, admit: &dyn Fn(&[&std::fs::File]) -> Result<(), Refusal>| {
            if let Some(found) = self.find(&root)? {
                // A Smart folder's journal only covers empty folders.
                let mut held = vec![found.1.try_clone().map_err(io)?.into()];
                for inner in [WORK, "work/item"] {
                    match open_beneath(&found.1, inner, DIR, 0) {
                        Ok(dir) => held.push(dir.into()),
                        Err(Refusal("not-found", _)) => break,
                        Err(e) => return Err(e),
                    }
                }
                admit(&held.iter().collect::<Vec<_>>())?;
                self.remove(found)?;
            }
            Ok(true)
        };
        crate::storage::smart_pools::writers::cleanup_restore(id, volume, remove).map(drop)
    }

    /// Nobody else could enter it, so all of it is from the restore.
    fn remove(&self, (parent, outer): (OwnedFd, OwnedFd)) -> Result<(), Refusal> {
        match remove(&outer, WORK) {
            Ok(()) | Err(Refusal("not-found", _)) => close(&parent, &self.name, &outer),
            Err(e) => Err(e),
        }
    }
}

static OPENED: OnceLock<mpsc::Sender<()>> = OnceLock::new();

/// A pool was opened. What waits for one can go on.
pub(crate) fn retry_staged_restores() {
    if let Some(waiting) = OPENED.get() {
        let _ = waiting.send(());
    }
}

pub fn recover_staged_restores(state: &StateFiles) {
    smart::recover(state);
    let Ok(records) = std::fs::read_dir(journals(state)) else {
        return;
    };
    let mut left: Vec<_> = records.flatten().map(|e| e.path()).collect();
    left.retain(|p| p.extension().is_none());
    if left.is_empty() {
        return;
    }
    let (send, opened) = mpsc::channel();
    let _ = OPENED.set(send);
    std::thread::spawn(move || {
        // A Smart folder opens within minutes. After that, disks may sleep.
        const FIRST: Duration = Duration::from_secs(2);
        const LONGEST: Duration = Duration::from_secs(4 * 3600);
        let mut pause = FIRST;
        loop {
            left.retain(|path| {
                clean(path)
                    .inspect_err(|e| tracing::debug!(reason=%e.1,"restore folder not removed yet"))
                    .is_err()
            });
            if left.is_empty() {
                break;
            }
            pause = match opened.recv_timeout(pause) {
                Ok(()) => FIRST,
                Err(_) => (pause * 2).min(LONGEST),
            };
        }
    });
}

#[test]
fn a_folder_left_by_a_crash_is_removed_and_a_swapped_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (share, records) = (dir.path().join("share"), dir.path().join("records"));
    std::fs::create_dir_all(share.join("photos")).unwrap();
    std::fs::create_dir(&records).unwrap();
    let root = open_root(share.to_str().unwrap()).unwrap();
    let photos = open_beneath(&root, "photos", DIR, 0).unwrap();
    for swapped in [false, true] {
        let path = records.join("job");
        let header = Share {
            root: location(&root).unwrap(),
            filesystem: filesystem(&root).unwrap(),
            smart: None,
        };
        crate::storage::state::write(&path, &header).unwrap();
        let file = std::fs::OpenOptions::new().append(true).open(&path);
        let job = Job {
            journal: Some(Journal {
                file: file.unwrap(),
                path: path.clone(),
                root: header.root,
            }),
            ..Job::default()
        };
        let (temp, _, work) = workspace(&photos, &job).unwrap();
        job.new_folder(&work, "item").unwrap();
        // Neither one it can't get at nor a damaged line keeps it from the rest.
        let link = share.join("link");
        std::os::unix::fs::symlink("photos", &link).unwrap();
        let file = std::fs::read_to_string(&path).unwrap();
        let (header, entry) = file.split_at(file.rfind("{\"").unwrap());
        let blocked = entry.replace("photos", "link");
        std::fs::write(&path, format!("{header}{blocked}damaged\n{entry}")).unwrap();
        let left = share.join("photos").join(temp);
        if swapped {
            std::fs::rename(&left, share.join("aside")).unwrap();
            std::fs::create_dir(&left).unwrap();
        }
        assert!(clean(&path).is_err());
        assert_eq!(left.exists(), swapped);
        std::fs::remove_file(link).unwrap();
        clean(&path).unwrap();
        assert!(!path.exists() && path.with_extension("damaged").exists());
    }
}
