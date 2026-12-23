//! A dying SSD often stays visible and only stops answering. Everything that
//! asks it for something then waits or fails. One that only holds caches is
//! disconnected, so that the pool goes on as if it had been pulled out.
use super::{Layout, Member, Result, absence, invalid, journal::Journal, ssd_tier, unavailable};
use std::collections::BTreeMap;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);
/// Every folder of the pool may wait for a disk that has failed once.
const AGAIN: Duration = Duration::from_secs(3);
/// One good answer starts these over.
const ERRORS: u32 = 3;
const SLOW_ANSWERS: u32 = 10;
const SLOW_FOR: Duration = Duration::from_secs(3 * 60);
/// Long for a few blocks, however busy the SSD is.
const SLOW: Duration = Duration::from_secs(2);
/// No working SSD takes this long for them.
const PATIENCE: Duration = Duration::from_secs(60);
/// Behind both record slots, where nothing is stored.
const UNUSED: u64 = 40 << 20;
/// Between two saves, even a very slow SSD can answer a single read at once.
const BLOCKS: u64 = 8;

#[derive(Default)]
struct Probe {
    asked: Option<Instant>,
    answered: Option<Instant>,
    /// When it was found to be silent for too long.
    silent: Option<Instant>,
    errors: u32,
    slow: u32,
    slow_since: Option<Instant>,
    given_up: bool,
}

impl Probe {
    fn due(&self) -> bool {
        let pause = if self.errors + self.slow > 0 {
            AGAIN
        } else {
            EVERY
        };
        !self.given_up && self.asked.is_none() && self.answered.is_none_or(|t| t.elapsed() >= pause)
    }

    fn dead(&mut self, now: Instant) -> bool {
        let silent = self
            .asked
            .is_some_and(|t| now.duration_since(t) >= PATIENCE);
        // After a pause of the whole server its answer may be about to come.
        let silent = if silent {
            now.duration_since(*self.silent.get_or_insert(now)) >= EVERY
        } else {
            self.silent = None;
            false
        };
        let slow = self.slow >= SLOW_ANSWERS
            && self
                .slow_since
                .is_some_and(|t| now.duration_since(t) >= SLOW_FOR);
        !self.given_up && (silent || slow || self.errors >= ERRORS)
    }

    fn answer(&mut self, took: Duration, result: std::io::Result<()>) -> std::io::Result<()> {
        let now = Instant::now();
        (self.asked, self.answered) = (None, Some(now));
        match result {
            Ok(()) if took < SLOW => {
                (self.errors, self.slow, self.slow_since) = (0, 0, None);
            }
            Ok(()) => {
                self.errors = 0;
                self.slow += 1;
                self.slow_since.get_or_insert(now);
            }
            Err(e) => {
                self.errors += u32::from(by_disk(&e));
                return Err(e);
            }
        }
        Ok(())
    }
}

static PROBES: Mutex<BTreeMap<String, Probe>> = Mutex::new(BTreeMap::new());

fn probes() -> std::sync::MutexGuard<'static, BTreeMap<String, Probe>> {
    PROBES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this disk holds a cache, and every file can be read without it.
fn only_caches(layout: &Layout, m: &Member) -> bool {
    let id = m.records_guid.as_str();
    let mut cached = false;
    for home in layout.homes().filter(|h| layout.home_uses(h, |g| g == id)) {
        cached |= layout.caches(home).any(|c| c.cache_members.contains(id));
        let copies = layout
            .caches(home)
            .filter(|c| c.cache_members.contains(id))
            .all(|c| c.exclusively_write_through());
        if !copies || layout.home_stored_on(home, |g| g == id) {
            return false;
        }
    }
    cached
}

/// Runs in the loss watcher, so nothing here may wait for a disk.
pub(super) fn watch(j: &Journal, pool: &str) {
    // A service that just started has nothing in memory yet.
    let snapshot = super::store::get_cached_layout_snapshot(pool)
        .or_else(|| j.single(&format!("pools/{pool}/layout-cache")).ok());
    let Some(snapshot) = snapshot else {
        return;
    };
    let layout = &snapshot.layout;
    for m in layout.members.iter().filter(|m| only_caches(layout, m)) {
        let id = &m.records_guid;
        let mut all = probes();
        if !absence::attached(m) {
            all.remove(id);
            continue;
        }
        let probe = all.entry(id.clone()).or_default();
        if probe.dead(Instant::now()) {
            probe.given_up = true;
            tracing::error!(pool, member = %id, "cache SSD does not answer, disconnecting it");
            let (pool, id) = (pool.to_owned(), id.clone());
            std::thread::spawn(move || {
                if let Err(e) = disconnect(&id) {
                    tracing::error!(pool, member = %id, %e, "cache SSD not disconnected");
                }
            });
        } else if probe.due() {
            probe.asked = Some(Instant::now());
            let (pool, id) = (pool.to_owned(), id.clone());
            let caches: Vec<_> = layout
                .cache_attachments
                .iter()
                .filter(|c| c.cache_members.contains(&id))
                .cloned()
                .collect();
            std::thread::spawn(move || {
                // Reading can still work when writing doesn't.
                let write = caches.iter().any(|c| ssd_tier::gave_up(&pool, c));
                let start = Instant::now();
                let result = ask(&id, write);
                let took = start.elapsed();
                let mut all = probes();
                let Some(probe) = all.get_mut(&id) else {
                    return;
                };
                if let Err(e) = probe.answer(took, result) {
                    tracing::warn!(member = %id, %e, "cache SSD failed to answer");
                } else if took >= SLOW {
                    tracing::warn!(member = %id, seconds = took.as_secs(), "cache SSD is very slow");
                }
            });
        }
    }
}

#[repr(align(4096))]
struct Block([u8; 4096]);

/// The server itself can lack memory or run out of open files.
fn by_disk(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(
            libc::EIO
                | libc::ENXIO
                | libc::ENODEV
                | libc::EREMOTEIO
                | libc::ETIMEDOUT
                | libc::ENODATA
                | libc::ENOSPC
                | libc::ENOLINK
                | libc::EBADE
                | libc::EILSEQ
                | libc::EROFS
        )
    )
}

/// Reads some blocks that nothing else uses, or writes one.
fn ask(id: &str, write: bool) -> std::io::Result<()> {
    let disk = std::fs::OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT)
        .open(format!("/dev/disk/by-partuuid/{id}"))?;
    let mut block = Block([0; 4096]);
    if write {
        disk.write_all_at(&block.0, UNUSED)?;
        return disk.sync_data();
    }
    (0..BLOCKS).try_for_each(|n| disk.read_exact_at(&mut block.0, UNUSED + n * 4096))
}

/// Takes the disk with this partition out of the kernel until it is connected
/// again or the server restarts.
fn disconnect(id: &str) -> Result<()> {
    let part = std::fs::canonicalize(format!("/dev/disk/by-partuuid/{id}")).map_err(unavailable)?;
    let name = part
        .file_name()
        .ok_or_else(|| invalid("unknown partition"))?;
    let part =
        std::fs::canonicalize(Path::new("/sys/class/block").join(name)).map_err(unavailable)?;
    let device = part
        .parent()
        .map(|disk| disk.join("device"))
        .ok_or_else(|| invalid("unknown disk"))?;
    let switches = switches(&device);
    if switches.is_empty() {
        return Err(invalid("this disk can't be disconnected"));
    }
    for switch in switches {
        std::fs::write(&switch, "1").map_err(unavailable)?;
    }
    Ok(())
}

/// SATA, SAS and USB disks have their own switch. An NVMe disk goes with its
/// controllers.
fn switches(device: &Path) -> Vec<PathBuf> {
    let own = device.join("delete");
    if own.exists() {
        return vec![own];
    }
    let mut controllers = vec![device.to_owned()];
    if let Ok(entries) = std::fs::read_dir(device) {
        controllers.extend(entries.flatten().map(|e| e.path()).filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.strip_prefix("nvme")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }));
    }
    controllers
        .into_iter()
        .filter(|c| c.join("transport").exists())
        .map(|c| c.join("device/remove"))
        .filter(|p| p.exists())
        .collect()
}

#[test]
fn only_an_ssd_that_keeps_failing_is_disconnected() {
    let start = Instant::now();
    let second = Duration::from_secs(1);
    let error = |code| Err(std::io::Error::from_raw_os_error(code));
    let mut p = Probe::default();
    for _ in 0..50 {
        let _ = p.answer(second, error(libc::EMFILE));
        let _ = p.answer(SLOW * 2, Ok(()));
    }
    assert!(!p.dead(start + second));
    assert!(p.dead(start + SLOW_FOR + second * 60));
    p.answer(second, Ok(())).unwrap();
    assert!(!p.dead(start + SLOW_FOR * 2));
    for _ in 0..ERRORS {
        assert!(!p.dead(start));
        let _ = p.answer(second, error(libc::EIO));
    }
    assert!(p.dead(start));
    let mut p = Probe {
        asked: Some(start),
        ..Probe::default()
    };
    assert!(!p.dead(start + PATIENCE));
    assert!(p.dead(start + PATIENCE + EVERY));
}
