//! Give file traffic priority during a regular Btrfs check. Never stop,
//! cancel or restart the check. The kernel still reads every block.
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(3);
// Reserve the last three seconds of every 15 (12 per minute) for unrestricted
// progress even when readers stay busy for the entire check.
const RESERVED: Duration = Duration::from_secs(3);
const PERIOD: Duration = Duration::from_secs(15);
const SAMPLE: Duration = Duration::from_millis(250);
// A nonzero floor lets a check make progress even under continuous use.
const BACKGROUND: &str = "1048576";

#[allow(
    unsafe_code,
    reason = "Linux filesystem notifications have no std wrapper"
)]
fn activity(root: &str, mask: u64) -> io::Result<File> {
    let path = CString::new(root)?;
    // FID mode supplies no file descriptors. Events are only a busy signal.
    // SAFETY: scalar flags, and we take ownership of the new fd exactly once.
    let fd = unsafe {
        libc::fanotify_init(
            libc::FAN_CLOEXEC | libc::FAN_NONBLOCK | libc::FAN_REPORT_FID,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fanotify_init returned a valid owned descriptor.
    let group = unsafe { File::from_raw_fd(fd) };
    // SAFETY: both the descriptor and terminated path live through the call.
    let rc = unsafe {
        libc::fanotify_mark(
            group.as_raw_fd(),
            libc::FAN_MARK_ADD | libc::FAN_MARK_FILESYSTEM,
            mask,
            libc::AT_FDCWD,
            path.as_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(group)
}

struct Limit {
    file: PathBuf,
    limited: bool,
}

impl Limit {
    fn set(&mut self, busy: bool) -> io::Result<()> {
        if self.limited == busy {
            return Ok(());
        }
        let current = fs::read_to_string(&self.file)?;
        if current.trim() != if busy { "0" } else { BACKGROUND } {
            // An operator's limit takes precedence.
            self.limited = false;
            return Err(io::Error::other("scrub limit changed"));
        }
        fs::write(&self.file, if busy { BACKGROUND } else { "0" })?;
        self.limited = busy;
        Ok(())
    }
}
impl Drop for Limit {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

pub(super) struct Guard(mpsc::Sender<()>, Option<thread::JoinHandle<()>>);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(worker) = self.1.take() {
            let _ = worker.join();
        }
    }
}

fn observe(
    group: &mut File,
    events: &mut [u8],
    last: &mut Option<Instant>,
    now: Instant,
) -> io::Result<()> {
    match group.read(events) {
        Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
        Ok(_) => *last = Some(now),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
        Err(e) => return Err(e),
    }
    Ok(())
}

// Scrub throttling can delay transaction commits. Yield only to readers,
// lifting the cap promptly for saves, including mixed workloads.
fn should_limit(
    start: Instant,
    now: Instant,
    read: Option<Instant>,
    write: Option<Instant>,
) -> bool {
    let recent = |t| now.duration_since(t) < QUIET;
    let phase = now.duration_since(start).as_secs() % PERIOD.as_secs();
    phase < (PERIOD - RESERVED).as_secs() && read.is_some_and(recent) && !write.is_some_and(recent)
}

// Keep the rest of this check at full speed, including later filesystems.
// Insert and remove under the pool ownership lock so a new lease starts clean.
static URGENT: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

pub(super) fn expedite(pool: &str, owner: &str) {
    if matches!(owner, "smart-pool-scrub" | "smart-parity-set-scrub") {
        URGENT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pool.to_owned());
    }
}

pub(crate) fn waiting(pool: Option<&str>) {
    if let Ok(owners) = super::pool_owners().lock() {
        for (id, (owner, _)) in owners.iter() {
            if pool.is_none_or(|p| p == id) {
                expedite(id, owner);
            }
        }
    }
}

pub(super) fn finished(pool: &str) {
    URGENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(pool);
}

pub(super) fn reset(uuid: &str) {
    let _ = limits(uuid);
}

fn claim(file: PathBuf) -> io::Result<Limit> {
    let mut limit = Limit {
        file,
        limited: false,
    };
    if fs::read_to_string(&limit.file)?.trim() == BACKGROUND {
        limit.limited = true;
        limit.set(false)?;
    }
    Ok(limit)
}

fn limits(uuid: &str) -> io::Result<Vec<Limit>> {
    if !super::records::guid(uuid) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let dir = format!("/sys/fs/btrfs/{uuid}/devinfo");
    Ok(fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| claim(entry.path().join("scrub_speed_max")).ok())
        .collect())
}

pub(super) fn watch(pool: &str, root: &str, uuid: &str) -> io::Result<Guard> {
    let mut limits = limits(uuid)?;
    let pool = pool.to_owned();
    // Separate groups keep writes visible even behind a burst of reads.
    let mut reads = activity(root, libc::FAN_OPEN | libc::FAN_ACCESS)?;
    let mut writes = activity(root, libc::FAN_MODIFY | libc::FAN_CLOSE_WRITE)?;
    let (stop, done) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("scrub-pace".into())
        .spawn(move || {
            let start = Instant::now();
            let mut last_read = None;
            let mut last_write = None;
            let mut events = [0u8; 65536];
            while matches!(done.recv_timeout(SAMPLE), Err(RecvTimeoutError::Timeout)) {
                if URGENT
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&pool)
                {
                    break;
                }
                let now = Instant::now();
                if observe(&mut writes, &mut events, &mut last_write, now).is_err()
                    || observe(&mut reads, &mut events, &mut last_read, now).is_err()
                {
                    break;
                }
                let busy = should_limit(start, now, last_read, last_write);
                limits.retain_mut(|limit| limit.set(busy).is_ok());
                if limits.is_empty() {
                    break;
                }
            }
        })?;
    Ok(Guard(stop, Some(worker)))
}

#[test]
fn restores_only_our_limit() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("scrub_speed_max");
    let limit = || Limit {
        file: file.clone(),
        limited: false,
    };
    fs::write(&file, "0\n").unwrap();
    {
        let mut cap = limit();
        cap.set(true).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), BACKGROUND);
        cap.set(false).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "0");
        cap.set(true).unwrap();
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "0");
    {
        let mut cap = limit();
        cap.set(true).unwrap();
        fs::write(&file, "8192").unwrap();
    }
    assert!(limit().set(true).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "8192");
}

#[test]
fn saves_and_quiet_restore_full_speed() {
    let first = Instant::now();
    assert_eq!(
        (0..60)
            .filter(|s| {
                let now = first + Duration::from_secs(*s);
                !should_limit(first, now, Some(now), None)
            })
            .count(),
        12
    );
    let t = Instant::now();
    let turn = t + PERIOD - RESERVED;
    assert!(!should_limit(t, turn, Some(turn), None));
    assert!(should_limit(t, t + PERIOD, Some(t + PERIOD), None));
    assert!(!should_limit(t, t, None, None));
    assert!(should_limit(t, t + SAMPLE, Some(t), None));
    assert!(!should_limit(t, t + SAMPLE, Some(t), Some(t + SAMPLE)));
    assert!(!should_limit(t, t + QUIET, Some(t), None));
    assert!(should_limit(t, t + QUIET, Some(t + SAMPLE), Some(t)));
}

#[test]
fn reclaim_only_the_reserved_rate() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("scrub_speed_max");
    for (before, after) in [
        (BACKGROUND, "0"),
        ("1048575", "1048575"),
        ("1048577", "1048577"),
    ] {
        fs::write(&file, before).unwrap();
        drop(claim(file.clone()).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), after);
    }
}

#[test]
fn waiting_change_expedites_only_the_current_check() {
    let pool = "pace-test";
    let lease = super::acquire_pool_lease(pool, "smart-pool-scrub").unwrap();
    waiting(Some(pool));
    assert!(URGENT.lock().unwrap().contains(pool));
    drop(lease);
    assert!(!URGENT.lock().unwrap().contains(pool));
}
