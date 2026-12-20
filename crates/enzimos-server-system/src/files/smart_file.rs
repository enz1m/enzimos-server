//! An unnamed file stays private until the download has succeeded. Keep the
//! creating thread's credentials for linkat, but take a fresh Smart writer
//! turn for each chunk. Never wait for network input inside a turn.
use super::*;
use crate::storage::smart_pools::writers::admission::MAX_PAYLOAD;
use rustix::fs::{self, AtFlags, Mode, OFlags, StatxFlags};
use std::fs::File;
use std::io::Write;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
    mpsc,
};

pub(crate) struct Target<'a> {
    pub folder: &'a Folder,
    pub uid: &'a str,
    pub account: &'a str,
    pub root: &'a str,
    pub relative: &'a str,
    pub cancelled: Arc<AtomicBool>,
}

pub(crate) type Sink<'a> = dyn FnMut(&[u8]) -> Result<(), Refusal> + Send + 'a;

struct Request {
    root: OwnedFd,
    data: Option<Vec<u8>>,
    reply: mpsc::SyncSender<Result<(), Refusal>>,
}

impl Target<'_> {
    pub fn restore<E>(
        &self,
        download: impl FnOnce(&mut Sink<'_>) -> Result<(), E>,
    ) -> Result<Result<(), E>, Refusal> {
        let who = owner(self.account)?;
        let (parent, name) = parent_and_name(self.relative)?;
        std::thread::scope(|scope| {
            let (send, requests) = mpsc::sync_channel::<Request>(0);

            let stopped = || refuse("internal", "Restore worker stopped");
            scope.spawn(move || {
                let mut file = Pending::default();
                if drop_privileges(who).is_err() {
                    return;
                }
                for Request { root, data, reply } in requests {
                    let result = (|| {
                        let dir =
                            open_beneath(&root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                        file.apply(&dir, &name, data.as_deref(), &self.cancelled)
                    })();
                    let done = result.is_err() || data.is_none();
                    if reply.send(result).is_err() || done {
                        break;
                    }
                }
            });
            let turn = move |data: Option<Vec<u8>>| {
                readiness::restore(
                    self.folder,
                    self.uid,
                    self.account,
                    self.cancelled.clone(),
                    || {
                        let (reply, responses) = mpsc::sync_channel(0);
                        send.send(Request {
                            root: open_root(self.root)?,
                            data,
                            reply,
                        })
                        .map_err(|_| stopped())?;
                        responses.recv().map_err(|_| stopped())?
                    },
                )
            };
            if let Err(e) = download(&mut |chunk| turn(Some(chunk.to_vec()))) {
                return Ok(Err(e));
            }
            turn(None)?;
            Ok(Ok(()))
        })
    }
}

#[derive(Default)]
struct Pending(Option<(OwnedFd, File)>);

fn identity(dir: &OwnedFd) -> Result<(u64, u32, u32, u64), Refusal> {
    let st = fs::statx(
        dir,
        "",
        AtFlags::EMPTY_PATH,
        StatxFlags::MNT_ID | StatxFlags::INO,
    )
    .map_err(|e| io(e.into()))?;
    // Different Btrfs subvolumes on one mount may reuse inode numbers.
    Ok((
        st.stx_mnt_id,
        st.stx_dev_major,
        st.stx_dev_minor,
        st.stx_ino,
    ))
}

impl Pending {
    fn apply(
        &mut self,
        dir: &OwnedFd,
        name: &str,
        data: Option<&[u8]>,
        cancelled: &AtomicBool,
    ) -> Result<(), Refusal> {
        if cancelled.load(Relaxed) || data.is_some_and(|b| b.len() > MAX_PAYLOAD) {
            return Err(refuse("request-invalid", "Restore interrupted"));
        }
        if self.0.is_none() {
            if stat_at(dir, name).is_ok() {
                return Err(refuse("exists", "Destination already exists"));
            }
            let fd = fs::openat(
                dir,
                ".",
                OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o660),
            )
            .map_err(|e| io(e.into()))?;
            self.0 = Some((dir.try_clone().map_err(io)?, File::from(fd)));
        }
        let (original, file) = self.0.as_mut().unwrap();
        if identity(original)? != identity(dir)? {
            return Err(refuse("request-invalid", "Destination folder changed"));
        }
        if let Some(chunk) = data {
            file.write_all(chunk).map_err(io)?;
            return file.sync_all().map_err(io);
        }
        file.sync_all().map_err(io)?;
        if cancelled.load(Relaxed) {
            return Err(refuse("request-invalid", "Restore interrupted"));
        }
        fs::linkat(&*file, "", dir, name, AtFlags::EMPTY_PATH).map_err(|e| io(e.into()))?;
        fs::fsync(dir).map_err(|e| io(e.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_restore_becomes_visible() {
        let temp = tempfile::tempdir().unwrap();
        let dir = open_root(temp.path().to_str().unwrap()).unwrap();
        let path = temp.path().join("video");
        let cancel = AtomicBool::new(false);
        let mut pending = Pending::default();
        pending
            .apply(&dir, "video", Some(&vec![1; MAX_PAYLOAD]), &cancel)
            .unwrap();
        pending.apply(&dir, "video", Some(b"end"), &cancel).unwrap();
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
        pending.apply(&dir, "video", None, &cancel).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes[..MAX_PAYLOAD].iter().all(|b| *b == 1));
        assert_eq!(&bytes[MAX_PAYLOAD..], b"end");
        Pending::default()
            .apply(&dir, "empty", None, &cancel)
            .unwrap();
        assert_eq!(
            std::fs::metadata(temp.path().join("empty")).unwrap().len(),
            0
        );
    }

    #[test]
    fn interrupted_or_redirected_restores_never_replace_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let dir = open_root(temp.path().to_str().unwrap()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let replacement = open_root(other.path().to_str().unwrap()).unwrap();
        let cancel = AtomicBool::new(false);
        let mut pending = Pending::default();
        assert!(
            pending
                .apply(&dir, "video", Some(&vec![0; MAX_PAYLOAD + 1]), &cancel)
                .is_err()
        );
        pending
            .apply(&dir, "video", Some(b"part"), &cancel)
            .unwrap();
        assert!(pending.apply(&replacement, "video", None, &cancel).is_err());
        cancel.store(true, Relaxed);
        assert!(pending.apply(&dir, "video", None, &cancel).is_err());
        assert!(!temp.path().join("video").exists());
        cancel.store(false, Relaxed);
        std::fs::write(temp.path().join("video"), b"existing").unwrap();
        assert!(pending.apply(&dir, "video", None, &cancel).is_err());
        drop(pending);
        assert_eq!(
            std::fs::read(temp.path().join("video")).unwrap(),
            b"existing"
        );
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
