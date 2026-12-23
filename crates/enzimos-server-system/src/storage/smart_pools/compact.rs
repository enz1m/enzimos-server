//! Deleted files leave room inside chunks that only hold files. When Btrfs has
//! no disk space left for its own data, a few of the emptiest are cleared.
use super::linux::command;
use super::store::IntentMount;
use super::writers::{Capacity, budget};
use super::{Layout, Result, Store, activation, growth, keep, pool_check::STORE_WAIT, require};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

/// Editing waits on every pool while a chunk is cleared, and Samba gives up
/// after 15 seconds. One pause clears at most one chunk of one area.
const PAUSE: Duration = Duration::from_secs(5);
/// Nobody can save to a folder that is stopped, so there it may take longer.
const STOPPED_PAUSE: Duration = Duration::from_secs(12);
/// After so many chunks took too long, a stopped folder rests as well.
const TRIES: u32 = 3;
const ROUNDS: usize = 4;
/// Lets the edits that waited go first.
const BETWEEN: Duration = Duration::from_secs(2);
/// After a chunk took too long. The wait doubles each time, and ends early
/// once this much more was deleted.
const REST: Duration = Duration::from_secs(10 * 60);
const LONGEST_REST: Duration = Duration::from_secs(60 * 60);
const DELETED: u64 = 256 << 20;
/// Saves that were already admitted still fit beside the chunk being cleared.
const FREE_DATA: u64 = 3 << 30;
/// What a save asks for so that the next ones need no full check. With less
/// they still work, but slowly.
const ROOM: budget::Charge = budget::Charge {
    data: 1 << 30,
    metadata: 576 << 20,
    allocate: true,
    deletes: false,
};

/// The free space of each area for which there was nothing to do. Looking reads
/// the disks, so an unchanged area is left alone and its disks can sleep.
static SEEN: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());
static RESTING: Mutex<BTreeMap<String, Rest>> = Mutex::new(BTreeMap::new());

/// The least free space for files since the last look.
static LEAST: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

/// Chunks that took too long. All others get their turn first.
static SLOW: Mutex<BTreeMap<String, Slow>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Default)]
struct Slow {
    chunks: BTreeSet<u64>,
    tries: u32,
}

struct Rest {
    until: Instant,
    wait: Duration,
    /// The room for files at that time.
    data: u64,
}

impl Rest {
    fn over(&self, data: u64) -> bool {
        self.until <= Instant::now() || data >= self.data.saturating_add(DELETED)
    }
}

enum Outcome {
    Cleared,
    Nothing,
    /// Looking alone took all the time there is.
    Late,
}

/// One file system and where it is mounted.
struct Home<'a> {
    area: &'a str,
    dir: String,
}

/// The file systems to look at. This reads no disk. One behind an SSD cache is
/// mounted elsewhere, so a power cut there would leave the clearing to the
/// kernel.
fn wanting<'a>(pool: &str, layout: &'a Layout) -> Vec<Home<'a>> {
    let areas = layout.areas.iter();
    let areas = areas.map(|a| (&a.fs_uuid, activation::path(pool, &a.fs_uuid)));
    let parity = layout.parity_sets.iter();
    let parity = parity.map(|p| (&p.fs_uuid, super::parity::mount_path(pool, &p.home_id)));
    let mirrors = layout.fast_mirrors.iter().map(|m| {
        let dir = super::ssd_tier::fast_mirror_mount_path(pool, &m.home_id);
        (&m.fs_uuid, dir)
    });
    areas
        .chain(parity)
        .chain(mirrors)
        .filter(|(area, dir)| wants(dir, area).unwrap_or(false))
        .filter(|(area, _)| {
            let cached = layout.caches(area).next().is_some();
            if cached {
                note(area, &Ok(Outcome::Nothing));
            }
            !cached
        })
        .map(|(area, dir)| Home { area, dir })
        .collect()
}

/// Whether a power cut can have left a clearing for us to stop. Elsewhere the
/// kernel goes on with it when it mounts, as it does with a change of disks.
fn paused(path: &str, area: &str) -> Result<bool> {
    Ok(activation::area_at(path).is_some() && interrupted(area)?)
}

fn slow(area: &str) -> Slow {
    let slow = SLOW.lock().unwrap_or_else(|e| e.into_inner());
    slow.get(area).cloned().unwrap_or_default()
}

fn rested(area: &str, data: u64) -> bool {
    let resting = RESTING.lock();
    resting.is_ok_and(|r| r.get(area).is_none_or(|r| r.over(data)))
}

fn wants(path: &str, area: &str) -> Result<bool> {
    let free = free(area)?;
    let news = SEEN.lock().is_ok_and(|seen| seen.get(area) != Some(&free));
    let eager = || slow(area).tries < TRIES && keep::stopped(area);
    Ok((rested(area, free.0) || eager())
        && (paused(path, area)? || news && low(path, area, free)?)
        && activation::option(path, "rw")?)
}

/// Whether a mounted area could give space back now. This reads no disk.
/// Everything else can wait for the regular maintenance: a look keeps saves on
/// all pools waiting.
pub(super) fn worth_it(path: &str, area: &str) -> bool {
    let deleted = deleted(area).unwrap_or(false);
    let now = keep::stopped(area) || keep::short(path).is_ok_and(|more| more.is_some());
    (now || deleted && keep::narrow(path).unwrap_or(false)) && wants(path, area).unwrap_or(false)
}

/// Whether enough was deleted since the last look. A copy doesn't count.
fn deleted(area: &str) -> Result<bool> {
    let (data, _) = free(area)?;
    let mut all = LEAST.lock().map_err(super::unavailable)?;
    Ok(all.get_mut(area).is_none_or(|least| {
        *least = data.min(*least);
        data >= least.saturating_add(DELETED)
    }))
}

/// Remembers how it went, so that the next look knows when it is worth it.
fn note(area: &str, outcome: &Result<Outcome>) {
    let (Ok(free), Ok(mut seen), Ok(mut resting)) = (free(area), SEEN.lock(), RESTING.lock())
    else {
        return;
    };
    if let Ok(mut least) = LEAST.lock() {
        match outcome {
            Ok(Outcome::Cleared) => least.remove(area),
            _ => least.insert(area.into(), free.0),
        };
    }
    let last = resting
        .remove(area)
        .filter(|r| free.0 < r.data.saturating_add(DELETED));
    let wait = match outcome {
        Ok(Outcome::Cleared) => return,
        Ok(Outcome::Nothing) => {
            seen.insert(area.into(), free);
            return;
        }
        Ok(Outcome::Late) => last.map_or(REST, |r| r.wait),
        Err(_) => last.map_or(REST, |r| (r.wait * 2).min(LONGEST_REST)),
    };
    let rest = Rest {
        until: Instant::now() + wait,
        wait,
        data: free.0,
    };
    resting.insert(area.into(), rest);
}

/// Whether a pool needs a closer look. This reads no disk.
pub(super) fn due(s: &Store, pool: &str) -> Result<bool> {
    let h = s.history(pool)?;
    if super::pool_busy(pool) || h.destroyed || !h.settled() || h.tip().is_none() {
        return Ok(false);
    }
    let layout = s.verified_layout(pool)?;
    Ok(!wanting(pool, &layout).is_empty())
}

pub(super) fn maintain(mount: &IntentMount, pool: &str) -> Result<()> {
    for round in 0..ROUNDS {
        if round > 0 {
            std::thread::sleep(BETWEEN);
        }
        if super::writers::cohort::stopping() || super::pool_busy(pool) {
            return Ok(());
        }
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        let until = Instant::now() + PAUSE;
        // A disk change or a check must not start in the middle of this.
        let Ok(_lease) = super::acquire_pool_lease(pool, "smart-pool-compact") else {
            return Ok(());
        };
        let h = s.history(pool)?;
        if h.destroyed || !h.settled() || h.tip().is_none() || s.has_active_job(pool)? {
            return Ok(());
        }
        let layout = s.verified_layout(pool)?;
        if activation::degraded(&layout) {
            return Ok(());
        }
        for Home { area, dir } in wanting(pool, &layout) {
            let outcome = clear_area(pool, &layout, area, &dir, until);
            note(area, &outcome);
            match outcome {
                Ok(Outcome::Nothing) if Instant::now() < until => continue,
                Err(e) => {
                    tracing::warn!(pool, area, %e, "deleted files still take up room");
                }
                Ok(_) => {}
            }
            // The others get their own pause.
            break;
        }
        if wanting(pool, &layout).is_empty() {
            return Ok(());
        }
    }
    Ok(())
}

fn clear_area(
    pool: &str,
    layout: &Layout,
    area: &str,
    dir: &str,
    until: Instant,
) -> Result<Outcome> {
    if paused(dir, area)? {
        forget_interrupted(dir, area)?;
    }
    let free = free(area)?;
    let more = budget::Charge {
        data: free.0.saturating_add(2 << 30),
        ..ROOM
    };
    let assess = |charge| budget::assess(pool, layout, area, charge, 0, &BTreeMap::new());
    // While the disks have space, the area grows instead. Saves over the
    // network ask for more room than what is held back.
    let grows = layout.areas.iter().any(|a| a.fs_uuid == area);
    if !low(dir, area, free)?
        || grows && matches!(assess(more)?, Capacity::Grow(_))
        || keep::short(dir)?.is_none() && assess(ROOM)? != Capacity::Full
    {
        return Ok(Outcome::Nothing);
    }
    let until = if keep::stopped(area) {
        until + (STOPPED_PAUSE - PAUSE)
    } else {
        until
    };
    clear_one(dir, area, until)
}

/// The room in the chunks for files and in those for Btrfs's own data.
fn free(area: &str) -> Result<(u64, u64)> {
    Ok((
        growth::chunk_headroom(area, "data")?,
        growth::chunk_headroom(area, "metadata")?,
    ))
}

fn low(path: &str, area: &str, (data, records): (u64, u64)) -> Result<bool> {
    let Some(more) = keep::short(path)? else {
        let reserve = growth::allocation(area, "global_rsv_size")?;
        return Ok(data >= FREE_DATA && records < reserve.saturating_add(1 << 30));
    };
    let enough = if keep::stopped(area) {
        1 << 30
    } else {
        FREE_DATA
    };
    Ok(data + more >= enough)
}

/// The files of a cleared chunk move into the room of the others.
fn clear_one(dir: &str, area: &str, until: Instant) -> Result<Outcome> {
    let mut slow = slow(area);
    if rested(area, free(area)?.0) {
        slow.tries = 0;
    }
    let next = keep::clearable(dir, &slow.chunks, until)?;
    let outcome = match next {
        _ if Instant::now() >= until => {
            slow.tries += 1;
            Ok(Outcome::Late)
        }
        None if slow.chunks.is_empty() => return Ok(Outcome::Nothing),
        None => {
            slow = Slow {
                tries: TRIES,
                ..Slow::default()
            };
            Ok(Outcome::Late)
        }
        Some(start) => move_chunk(dir, start, until).inspect_err(|_| {
            slow.chunks.insert(start);
            slow.tries += 1;
        }),
    };
    let mut all = SLOW.lock().map_err(super::unavailable)?;
    all.insert(area.into(), slow);
    outcome
}

/// Moves files to a new tier until records have room to grow on the old ones
/// too. The caller has closed the folder. What is left is cleared later like
/// deleted files.
pub(super) fn make_room(dir: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        if keep::short(dir)?.is_none() {
            break;
        }
        let Some(start) = keep::clearable(dir, &BTreeSet::new(), until)? else {
            break;
        };
        move_chunk(dir, start, until)?;
    }
    Ok(())
}

fn move_chunk(dir: &str, start: u64, until: Instant) -> Result<Outcome> {
    let filter = format!("-dvrange={start}..{},limit=1", start + 1);
    let (done, finished) = mpsc::channel::<()>();
    let moved = std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut late = false;
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                finished.recv_timeout(Duration::from_millis(200))
            {
                if !late && (Instant::now() >= until || super::writers::cohort::stopping()) {
                    // Fails until the balance has started, or once it ended.
                    late = command("btrfs", &["balance", "cancel", dir]).is_ok();
                }
            }
        });
        let moved = command("btrfs", &["balance", "start", &filter, dir]);
        drop(done);
        moved
    })?;
    // A cancelled balance succeeds without telling a number.
    require(moved.contains("had to relocate"), "clearing took too long")?;
    if moved.contains("relocate 0 out of") {
        return Ok(Outcome::Nothing);
    }
    tracing::info!(%dir, "cleared a chunk of deleted files");
    Ok(Outcome::Cleared)
}

/// Stops a clearing that a power cut interrupted. Until then the kernel lets
/// no home grow and no disk change start.
pub(super) fn forget_interrupted(dir: &str, area: &str) -> Result<()> {
    if interrupted(area)? {
        command("btrfs", &["balance", "cancel", dir])?;
    }
    Ok(())
}

pub(super) fn interrupted(area: &str) -> Result<bool> {
    let running = std::fs::read_to_string(format!("/sys/fs/btrfs/{area}/exclusive_operation"))
        .map_err(super::unavailable)?;
    Ok(running.trim() == "balance paused")
}
