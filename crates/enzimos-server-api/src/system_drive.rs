//! Keep disk I/O off the health request path. Only a kernel error can
//! trip the warning. A blocked or slow read has no deadline.
use nix::libc;
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{fs::OpenOptions, path::Path, time::Duration};

#[repr(align(4096))]
struct Block([u8; 4096]);

fn failed(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EIO | libc::ENODEV | libc::ENXIO | libc::EROFS)
    )
}

pub fn watch(dir: &Path) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let live = Arc::downgrade(&flag);
    let path = dir.join("drive-check");
    std::thread::spawn(move || {
        let run = || -> io::Result<()> {
            let mut block = Block([0; 4096]);
            // Incompressible and larger than a Btrfs inline extent so direct
            // reads reach the device even if the dashboard is entirely cached.
            if !path.try_exists()? || path.metadata()?.len() != 4096 {
                getrandom::fill(&mut block.0)
                    .map_err(|_| io::Error::other("random bytes unavailable"))?;
                let mut file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&path)?;
                file.write_all(&block.0)?;
                file.sync_all()?;
            }
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECT | libc::O_NOFOLLOW)
                .open(&path)?;
            while live.strong_count() != 0 {
                file.read_exact_at(&mut block.0, 0)?;
                if nix::sys::statvfs::statvfs(&path)
                    .is_ok_and(|s| s.flags().contains(nix::sys::statvfs::FsFlags::ST_RDONLY))
                {
                    return Err(io::Error::from_raw_os_error(libc::EROFS));
                }
                std::thread::sleep(Duration::from_secs(10));
            }
            Ok(())
        };
        if let Err(error) = run() {
            if failed(&error)
                && let Some(flag) = live.upgrade()
            {
                flag.store(true, Ordering::Release);
            }
            tracing::warn!(%error,"system drive check stopped");
        }
    });
    flag
}
