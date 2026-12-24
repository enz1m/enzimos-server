//! Stops an app that writes too much inside its own container, where neither
//! the app's data limit nor a quota applies.
use super::*;
use crate::storage::{pools, state::StateFiles};
use std::time::Duration;

const LIMIT: u64 = 10 << 30;
const EVERY: Duration = Duration::from_secs(300);
/// Less than this is what an idle Docker writes by itself.
const CHANGE: u64 = 16 << 20;
/// Growth that can't wait for the next regular look.
const BURST: u64 = 1 << 30;

/// The last look at a container's files.
#[derive(Clone, Copy)]
struct Look {
    bytes: u64,
    /// In use on Docker's file system then.
    used: u64,
    at: Instant,
    took: Duration,
}
static LOOKS: Mutex<BTreeMap<String, Look>> = Mutex::new(BTreeMap::new());

/// The file system knows its used space without reading a disk. While it stays
/// the same nothing was written, and looking could wake a sleeping disk.
fn due(last: &Look, used: u64, almost_full: bool, elapsed: Duration) -> bool {
    let regular = EVERY.max(last.took * 100).min(EVERY * 12);
    let urgent = if almost_full { CHANGE } else { BURST };
    used.abs_diff(last.used) >= CHANGE && elapsed >= regular
        || used.saturating_sub(last.used) >= urgent && elapsed >= last.took * 10
}

fn almost_full(used: u64, free: u64) -> bool {
    let percent = u128::from(enzimos_server_protocol::POOL_ALMOST_FULL);
    u128::from(used) * 100 >= (u128::from(used) + u128::from(free)) * percent
}

/// On an almost full pool an app may not hold more than what is left, but
/// always the little that every app writes.
fn allowed(used: u64, free: u64) -> u64 {
    if almost_full(used, free) {
        LIMIT.min(free.max(CHANGE))
    } else {
        LIMIT
    }
}

fn measure(upper: &str) -> Option<u64> {
    let out = std::process::Command::new("/usr/bin/nice")
        .args(["-n", "19", "/usr/bin/ionice", "-c", "3"])
        .args(["/usr/bin/timeout", "-k", "3", "300"])
        .args(["/usr/bin/du", "-sx", "--block-size=1", "--", upper])
        .output()
        .ok()?;
    // Files that vanish meanwhile change the exit status, not the total.
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn size(id: &str, engine: &str, used: u64, hurry: bool) -> Result<u64> {
    let last = LOOKS
        .lock()
        .map_err(|_| "Sizes unavailable")?
        .get(id)
        .copied();
    if let Some(last) = last.filter(|l| !due(l, used, hurry, l.at.elapsed())) {
        return Ok(last.bytes);
    }
    let driver = runtime::inspect(id)?["GraphDriver"]["Data"]["UpperDir"].clone();
    let upper = driver
        .as_str()
        .filter(|p| Path::new(p).starts_with(Path::new(engine).join("overlay2")))
        .ok_or("Unexpected container storage")?;
    let start = Instant::now();
    let bytes = measure(upper).unwrap_or_else(|| {
        tracing::warn!("a custom app's files could not be measured");
        last.map_or(0, |l| l.bytes)
    });
    let look = Look {
        bytes,
        used,
        at: Instant::now(),
        took: start.elapsed(),
    };
    LOOKS
        .lock()
        .map_err(|_| "Sizes unavailable")?
        .insert(id.into(), look);
    Ok(bytes)
}

fn stop(found: &Record) -> Result<()> {
    let _work = change_guard()?;
    let mut r = State::read()?
        .apps
        .remove(&found.plan.id)
        .ok_or("App removed")?;
    if !r.desired || r.containers != found.containers {
        return Ok(());
    }
    r.desired = false;
    r.cleanup_pending = true;
    r.status = status::TOO_LARGE.into();
    r.last_logs = None;
    let g = lock()?;
    runtime::persist(&g, &r)?;
    g.audit("supervisor", "custom-too-large", &r.revision, "stopped")
        .map_err(|_| "Audit unavailable")?;
    drop(g);
    // Lets the app finish writing to its folders.
    let _ = runtime::pause(&r);
    runtime::stop(&r)?;
    r.cleanup_pending = false;
    r.containers.clear();
    runtime::persist(&lock()?, &r)
}

/// Runs beside the supervisor and takes its lock only to stop an app.
pub fn watch() {
    if !crate::update::automation_ready() {
        return;
    }
    let Ok(db) = State::read() else { return };
    let writable = |r: &Record| -> Vec<String> {
        r.containers
            .iter()
            .filter(|(key, _)| !r.plan.stack.services[*key].read_only_system)
            .map(|(_, (id, _))| id.clone())
            .collect()
    };
    let apps: Vec<_> = db
        .apps
        .values()
        .filter(|r| r.desired && !r.cleanup_pending && r.in_flight.is_none())
        .map(|r| (r, writable(r)))
        .filter(|(_, ids)| !ids.is_empty())
        .collect();
    if let Ok(mut looks) = LOOKS.lock() {
        looks.retain(|id, _| apps.iter().any(|(_, ids)| ids.contains(id)));
    }
    if apps.is_empty() {
        return;
    }
    let (Some(root), Some(engine)) = (
        crate::apps::Apps::docker_root(),
        crate::apps::Apps::engine_path(),
    ) else {
        return;
    };
    let Ok(stat) = nix::sys::statvfs::statvfs(root.as_str()) else {
        return;
    };
    let used = (stat.blocks() - stat.blocks_free()) * stat.fragment_size();
    let Some((pool_used, free)) = pools::space(&StateFiles::system().workloads(), &root) else {
        return;
    };
    for (r, ids) in apps {
        let hurry = almost_full(pool_used, free);
        let sizes: Result<Vec<u64>> = ids
            .iter()
            .map(|id| size(id, &engine, used, hurry))
            .collect();
        if sizes.is_ok_and(|s| s.iter().sum::<u64>() > allowed(pool_used, free))
            && let Err(e) = stop(r)
        {
            tracing::warn!(app = %r.plan.id, %e, "an app over its limit is still running");
        }
    }
}

#[test]
fn looks_only_after_writes_and_leaves_room_on_a_full_pool() {
    let last = Look {
        bytes: 0,
        used: 50 << 30,
        at: Instant::now(),
        took: Duration::from_secs(6),
    };
    let day = Duration::from_secs(86400);
    assert!(!due(&last, last.used, true, day));
    assert!(due(&last, last.used + CHANGE, false, day));
    assert!(!due(&last, last.used + CHANGE, false, EVERY));
    assert!(due(&last, last.used + CHANGE, true, EVERY));
    assert!(due(&last, last.used + BURST, false, EVERY));
    assert_eq!(allowed(94 << 30, 6 << 30), LIMIT);
    assert_eq!(allowed(95 << 30, 5 << 30), 5 << 30);
    assert_eq!(allowed(95 << 30, 0), CHANGE);
    assert_eq!(allowed(950 << 30, 50 << 30), LIMIT);
}
