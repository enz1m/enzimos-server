//! Discard incomplete files even if their pool was unavailable at cancellation.

use super::*;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Temporary {
    folder: PathBuf,
    filesystem: u64,
    directory: u64,
    inode: u64,
    name: String,
    pool: Option<String>,
}

impl Temporary {
    pub(super) fn new(
        dir: &OwnedFd,
        file: &OwnedFd,
        name: &str,
        pool: Option<&str>,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            folder: std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd())).map_err(io)?,
            filesystem: rustix::fs::fstatvfs(dir).map_err(|e| io(e.into()))?.f_fsid,
            directory: fstat(dir)?.st_ino,
            inode: fstat(file)?.st_ino,
            name: name.into(),
            pool: pool.map(str::to_owned),
        })
    }

    fn validate(&self) -> Result<(), Refusal> {
        let valid = self.name.strip_prefix(UPLOAD_PREFIX).is_some_and(|suffix| {
            suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        });
        if !valid || !self.folder.is_absolute() {
            return Err(refuse("request-invalid", "not an upload"));
        }
        Ok(())
    }

    fn clean(&self) -> Result<(), Refusal> {
        if self
            .pool
            .as_deref()
            .is_some_and(crate::storage::unreadable::is)
        {
            return Err(refuse("pool-unavailable", "the upload pool is unavailable"));
        }
        let dir = open_root(self.folder.to_str().unwrap_or_default())?;
        let fs = rustix::fs::fstatvfs(&dir).map_err(|e| io(e.into()))?;
        if fs.f_fsid != self.filesystem || fstat(&dir)?.st_ino != self.directory {
            return Err(refuse(
                "pool-unavailable",
                "the upload folder is unavailable",
            ));
        }
        match stat_at(&dir, &self.name) {
            Ok(st) if is_file(&st) && st.st_ino == self.inode => unlink_at(&dir, &self.name, false)
                .or_else(|e| if e.0 == "not-found" { Ok(()) } else { Err(e) }),
            Ok(_) | Err(Refusal("not-found", _)) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

pub(super) fn discard(state: &StateFiles, details: Value) -> Result<(), Refusal> {
    let upload: Temporary =
        serde_json::from_value(details).map_err(|_| refuse("request-invalid", "not an upload"))?;
    upload.validate()?;
    crate::storage::state::write(&state.upload_cleanup().join(&upload.name), &upload)
}

fn clean_record(path: &Path) -> Result<(), Refusal> {
    let bytes = std::fs::read(path).map_err(io)?;
    let Ok(upload) = serde_json::from_slice::<Temporary>(&bytes) else {
        return std::fs::rename(path, path.with_extension("damaged")).map_err(io);
    };
    upload.validate()?;
    upload.clean()?;
    std::fs::remove_file(path).map_err(io)
}

pub fn recover(state: StateFiles) {
    std::thread::spawn(move || {
        let directory = state.upload_cleanup();
        loop {
            for entry in std::fs::read_dir(&directory)
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = entry.path();
                if path.extension().is_none() {
                    let _ = clean_record(&path);
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
}

#[test]
fn cleanup_removes_only_the_interrupted_file() {
    let folder = tempfile::tempdir().unwrap();
    let dir = open_root(folder.path().to_str().unwrap()).unwrap();
    let name = ".enzimos-upload-0123456789abcdef";
    let path = folder.path().join(name);
    let file = std::fs::File::create(&path).unwrap().into();
    let upload = Temporary::new(&dir, &file, name, None).unwrap();

    let moved = folder.path().join("moved");
    std::fs::rename(&path, &moved).unwrap();
    std::fs::write(&path, b"another file").unwrap();
    upload.clean().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"another file");

    std::fs::rename(moved, &path).unwrap();
    upload.clean().unwrap();
    assert!(!path.exists());
}
