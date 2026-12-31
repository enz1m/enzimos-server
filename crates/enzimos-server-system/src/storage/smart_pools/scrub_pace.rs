//! Give file traffic priority during a regular Btrfs check. Never stop,
//! cancel or restart the check. The kernel still reads every block.
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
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

const SPEEDS: [&str; 2] = ["sync_speed_max", "sync_speed_min"];
// Slower than any array, so that md holds its check back.
const HELD: &str = "1021";
// A held check goes on this long after the last save or read.
const HOLD: Duration = Duration::from_secs(1);
const GLANCE: Duration = Duration::from_millis(50);
// Which array has our limits, and which ones. Nothing else is ever restored.
const RECORDS: &str = "/run/enzimos-server-system/held-checks";
static ARRAYS: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Array {
    md: PathBuf,
    record: PathBuf,
    uuid: String,
    held: bool,
}

impl Array {
    fn hold(&mut self, hold: bool) -> io::Result<()> {
        if self.held == hold {
            return Ok(());
        }
        let _one = ARRAYS.lock().unwrap_or_else(|e| e.into_inner());
        if !hold {
            release(&self.md, &self.record)?;
            self.held = false;
            return Ok(());
        }
        for key in SPEEDS {
            let speed = fs::read_to_string(self.md.join(key))?;
            if super::writers::cohort::stopping() || !speed.trim().ends_with("(system)") {
                return Err(io::Error::other("the check speed is not ours to change"));
            }
        }
        self.held = true;
        fs::write(
            &self.record,
            format!("{}\n{}", self.uuid, SPEEDS.join("\n")),
        )?;
        SPEEDS
            .iter()
            .try_for_each(|key| fs::write(self.md.join(key), HELD))
    }
}

impl Drop for Array {
    fn drop(&mut self) {
        if let Err(e) = self.hold(false) {
            tracing::warn!(md = %self.md.display(), %e, "could not restore the check speed");
        }
    }
}

/// Restores what the record names, if it is still ours on the same array. The
/// record stays until that succeeded.
fn release(md: &Path, record: &Path) -> io::Result<()> {
    let ours = match fs::read_to_string(record) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        ours => ours?,
    };
    let mut ours = ours.lines();
    let uuid = ours.next().unwrap_or_default();
    if md.is_dir() && fs::read_to_string(md.join("uuid"))?.trim() == uuid {
        let restore = |key| {
            let file = md.join(key);
            let speed = fs::read_to_string(&file)?;
            if speed.trim().trim_end_matches(" (local)") == HELD {
                fs::write(file, "system")?;
            }
            Ok(())
        };
        // One that fails must not keep the other.
        let done: Vec<io::Result<()>> = ours
            .filter(|key| SPEEDS.contains(key))
            .map(restore)
            .collect();
        done.into_iter().collect::<io::Result<()>>()?;
    }
    fs::remove_file(record)
}

/// Before and after this service runs, no array may be left slowed down.
pub fn release_arrays() {
    let _one = ARRAYS.lock().unwrap_or_else(|e| e.into_inner());
    for record in fs::read_dir(RECORDS).into_iter().flatten().flatten() {
        let md = Path::new("/sys/block").join(record.file_name()).join("md");
        if let Err(e) = release(&md, &record.path()) {
            tracing::warn!(md = %md.display(), %e, "could not restore the check speed");
        }
    }
}

/// The array, while it is complete and does nothing but its check.
fn checking(md: &Path) -> Option<String> {
    let read = |key| Some(fs::read_to_string(md.join(key)).ok()?.trim().to_owned());
    (read("sync_action")? == "check" && read("degraded")? == "0").then(|| read("uuid"))?
}

// Reads and writes of the array so far, and whether one is running. The check
// itself is not counted.
fn traffic(stat: &str) -> Option<(String, bool)> {
    let stat: Vec<_> = stat.split_whitespace().collect();
    let done = format!("{} {}", stat.first()?, stat.get(4)?);
    Some((done, *stat.get(8)? != "0"))
}

fn should_hold(start: Instant, now: Instant, used: Option<Instant>) -> bool {
    let phase = now.duration_since(start).as_secs() % PERIOD.as_secs();
    phase < (PERIOD - RESERVED).as_secs() && used.is_some_and(|t| now.duration_since(t) < HOLD)
}

/// Holds a planned md check back while the array is in use. Its queue would
/// keep every save waiting. For checks that nobody waits for only. The first
/// sign of anything else, like a rebuild, ends it for good.
pub(super) fn watch_array(pool: &str, kname: &str) -> io::Result<Guard> {
    let block = PathBuf::from("/sys/block").join(kname);
    let md = block.join("md");
    let uuid = checking(&md).ok_or_else(|| io::Error::other("no check is running"))?;
    fs::create_dir_all(RECORDS)?;
    let mut array = Array {
        md,
        record: Path::new(RECORDS).join(kname),
        uuid,
        held: true,
    };
    // An earlier check can have failed to.
    array.hold(false)?;
    let pool = pool.to_owned();
    let (stop, done) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("check-pace".into())
        .spawn(move || {
            let start = Instant::now();
            let mut before = None;
            let mut used = None;
            while matches!(done.recv_timeout(GLANCE), Err(RecvTimeoutError::Timeout)) {
                if checking(&array.md).as_ref() != Some(&array.uuid) {
                    break;
                }
                let urgent = URGENT
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&pool);
                let stat = fs::read_to_string(block.join("stat")).ok();
                let Some((count, running)) = stat.as_deref().and_then(traffic) else {
                    break;
                };
                let now = Instant::now();
                if running || before.as_ref().is_some_and(|b| *b != count) {
                    used = Some(now);
                }
                before = Some(count);
                if urgent || array.hold(should_hold(start, now, used)).is_err() {
                    break;
                }
            }
        })?;
    Ok(Guard(stop, Some(worker)))
}

#[test]
fn a_held_check_keeps_its_turns_and_an_operators_limit() {
    let t = Instant::now();
    let held = |s| {
        should_hold(
            t,
            t + Duration::from_secs(s),
            Some(t + Duration::from_secs(s)),
        )
    };
    assert_eq!((0..60).filter(|s| !held(*s)).count(), 12);
    assert!(!should_hold(t, t + HOLD, Some(t)));

    let dir = tempfile::tempdir().unwrap();
    let md = dir.path();
    let record = md.join("record");
    let put = |key: &str, value: &str| fs::write(md.join(key), value).unwrap();
    let set = |speed: &str| SPEEDS.map(|key| put(key, speed));
    let is = |speed: &str| {
        SPEEDS
            .iter()
            .all(|key| fs::read_to_string(md.join(key)).unwrap() == speed)
    };
    let array = || Array {
        md: md.into(),
        record: record.clone(),
        uuid: "a".into(),
        held: false,
    };
    put("uuid", "a\n");
    set("200000 (system)\n");
    let mut ours = array();
    ours.hold(true).unwrap();
    assert!(is(HELD));
    // It stays ours until it could be restored.
    fs::remove_file(md.join("uuid")).unwrap();
    assert!(ours.hold(false).is_err());
    put("uuid", "a\n");
    drop(ours);
    assert!(is("system") && !record.exists());
    // An operator's own limits, even with our value, and another array.
    set("1021 (local)\n");
    assert!(array().hold(true).is_err());
    release(md, &record).unwrap();
    assert!(is("1021 (local)\n"));
    fs::write(&record, "b\nsync_speed_max\nsync_speed_min").unwrap();
    release(md, &record).unwrap();
    assert!(is("1021 (local)\n") && !record.exists());

    put("degraded", "0\n");
    put("sync_action", "check\n");
    assert_eq!(checking(md).as_deref(), Some("a"));
    put("sync_action", "recover\n");
    assert_eq!(checking(md), None);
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
