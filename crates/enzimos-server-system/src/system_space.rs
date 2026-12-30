//! Keep login and cleanup writable even when Btrfs runs out of metadata.
//! The cache subvolume stays outside the root restore point.
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static REQUESTED: AtomicBool = AtomicBool::new(false);
const RETRY: Duration = Duration::from_secs(3600);
const BACKOFF: &str = "/var/cache/enzimos-server/dashboard.backoff";

const MIB: u64 = 1 << 20;
const SIZE: u64 = 64 * MIB;
const CACHE: &str = "/var/cache/enzimos-server";
const RESERVE: &str = "/var/cache/enzimos-server/dashboard.reserve";

fn available() -> Option<u64> {
    let fs = rustix::fs::statvfs(CACHE).ok()?;
    Some(fs.f_bavail.saturating_mul(fs.f_frsize))
}

// Btrfs can refuse a new inode while statvfs still reports free data.
// The API has a private /dev, so locate the system mapping through sysfs.
fn metadata_free() -> Option<u64> {
    static ALLOCATION: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let dir = ALLOCATION.get_or_init(|| {
        fs::read_dir("/sys/fs/btrfs")
            .ok()?
            .flatten()
            .find_map(|entry| {
                let path = entry.path();
                fs::read_dir(path.join("devices"))
                    .ok()?
                    .flatten()
                    .any(|device| {
                        fs::read_to_string(device.path().join("dm/name"))
                            .is_ok_and(|name| name.trim() == "enzimos-root")
                    })
                    .then(|| path.join("allocation/metadata"))
            })
    });
    let dir = dir.as_ref()?;
    let read = |key| {
        fs::read_to_string(dir.join(key))
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    Some(read("total_bytes")?.saturating_sub(read("bytes_used")?))
}

// Both services may release. Only a refill needs exclusive access. Keeping
// the shared lock until apply returns also covers cleanup on early errors.
pub(crate) fn release() -> Option<File> {
    let dir = File::open(CACHE).ok()?;
    dir.lock_shared().ok()?;
    if fs::remove_file(RESERVE).is_ok() {
        backoff();
        let _ = rustix::fs::syncfs(&dir);
    }
    Some(dir)
}

pub fn make_room() {
    if available().is_some_and(|n| n < SIZE) || metadata_free().is_some_and(|n| n < 32 * MIB) {
        REQUESTED.store(true, Ordering::Release);
        let _ = release();
        REQUESTED.store(false, Ordering::Release);
    }
}

fn backoff() {
    // The other service may own the previous marker. Never follow links.
    let _ = fs::remove_file(BACKOFF);
    let _ = File::create_new(BACKOFF);
}

fn headroom(metadata_mib: u64) -> bool {
    !REQUESTED.load(Ordering::Acquire)
        && available().is_some_and(|n| n >= SIZE + 2048 * MIB)
        && metadata_free().is_some_and(|n| n >= metadata_mib * MIB)
}

pub fn refill() {
    static FAILED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let Ok(mut failed) = FAILED.try_lock() else {
        return;
    };
    if failed.is_some_and(|t| t.elapsed() < RETRY) {
        return;
    }
    let Ok(dir) = File::open(CACHE) else { return };
    if dir.try_lock().is_err()
        || !headroom(96)
        || fs::symlink_metadata(BACKOFF)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() < RETRY)
        || fs::symlink_metadata(RESERVE).is_ok_and(|m| m.blocks() * 512 >= SIZE)
    {
        return;
    }
    if allocate(Path::new(RESERVE)).is_err() {
        let _ = fs::remove_file(RESERVE);
        backoff();
        *failed = Some(Instant::now());
    }
}

fn allocate(path: &Path) -> std::io::Result<()> {
    let file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;

    // Attributes occupy metadata leaves even with compression. Allocate data
    // last so a partial file cannot be mistaken for a full reserve.
    for i in 0..1024 {
        if i % 32 == 0 && !headroom(64) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        rustix::fs::fsetxattr(
            &file,
            format!("user.room{i}"),
            &[0; 12288],
            rustix::fs::XattrFlags::empty(),
        )?;
    }
    if !headroom(64) {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    nix::fcntl::posix_fallocate(&file, 0, SIZE as i64)?;
    Ok(())
}
