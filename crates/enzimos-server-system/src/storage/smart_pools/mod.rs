//! Smart pool records, pre-activation checks and resumable Linux jobs.
//! Only locally enrolled decisions authorize a layout.

mod absence;
mod access;
pub mod activation;
mod adoption;
mod again;
pub mod app_folders;
mod assembly;
pub(super) mod audit;
pub mod backend;
pub(crate) mod backup;
pub(crate) mod bring;
mod cache_replace;
mod cache_ssd;
pub mod checksums;
mod compact;
mod conversion;
mod create;
mod crypto;
mod damage;
mod discard;
mod disk_move;
mod expand;
mod failing;
pub(crate) use expand::refresh_growth;
mod first_pass;
mod folders;
mod found;
mod fullness;
pub(super) mod go_back;
mod growth;
pub mod guard;
pub mod health;
pub mod jobs;
mod journal;
pub mod keep;
mod kept_key;
pub mod ledger;
mod linux;
pub mod live_change;
mod look;
mod manifest;
mod media;
pub(crate) mod names;
mod one_side;
mod overlay;
pub mod parity;
mod parity_capacity;
pub mod placement;
pub mod policy;
pub mod pool_check;
pub mod preview;
pub mod provision;
mod quiet;
pub mod readiness;
pub mod ready;
mod records;
mod returned;
pub mod schedule;
pub(crate) mod scrub_pace;
pub use scrub_pace::release_arrays;
pub mod silent_disk;
mod snapshots;
pub mod ssd_tier;
mod store;
mod telemetry;
mod topology;
pub mod workloads;
pub mod writers;

pub use assembly::{Assembly, MemberState};
pub(crate) use backend::in_turn;
pub use media::RecordDisk;
pub use records::{Area, Folder, Layout, Member, Revision};
pub(crate) use returned::{LEFT_BEFORE, copying_folder};
pub use store::{AccountEvent, IntentMount, Store};

use crate::operation::Refusal;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

type Result<T> = std::result::Result<T, Refusal>;

/// The failure of a task that is tried again and again, unless it failed with
/// the same words last time.
pub fn news<T>(pool: &str, task: &'static str, result: &Result<T>) -> Option<Refusal> {
    static LAST: Mutex<BTreeMap<(String, &str), Refusal>> = Mutex::new(BTreeMap::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let key = (pool.to_owned(), task);
    match result {
        Ok(_) => {
            last.remove(&key);
            None
        }
        Err(e) => (last.insert(key, e.clone()).as_ref() != Some(e)).then(|| e.clone()),
    }
}

static POOL_OWNERS: OnceLock<Mutex<BTreeMap<String, (String, std::thread::ThreadId)>>> =
    OnceLock::new();

fn pool_owners() -> &'static Mutex<BTreeMap<String, (String, std::thread::ThreadId)>> {
    POOL_OWNERS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// RAII per-pool ownership fence held across unlocked long-running work.
/// Prevents concurrent activation, writer admission, topology changes, or a second
/// job on the same pool while allowing the lease holder itself to complete writer
/// retirement and allowing other pools to dispatch freely.
pub(super) struct PoolLease {
    pool: String,
    owner: String,
}

impl Drop for PoolLease {
    fn drop(&mut self) {
        if let Ok(mut map) = pool_owners().lock()
            && map.get(&self.pool).is_some_and(|(v, _)| v == &self.owner)
        {
            if self.owner == REFILL
                && let Some(done) = more_parts().get_mut(&self.pool)
            {
                *done = true;
            }
            scrub_pace::finished(&self.pool);
            map.remove(&self.pool);
            super::error_time::changed();
        }
    }
}

/// The files of a home are being copied to a new disk.
const REFILL: &str = "smart-fast-mirror-refill";

impl PoolLease {
    /// The rest takes hours and keeps only this pool busy.
    pub(super) fn refill(&mut self) {
        if let Ok(mut map) = pool_owners().lock()
            && let Some((owner, _)) = map.get_mut(&self.pool)
        {
            *owner = REFILL.to_owned();
            self.owner = REFILL.to_owned();
        }
    }
}

/// Pools whose lost disk has other parts to repair after its Fast mirror half,
/// and whether that half is done.
static MORE_PARTS: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

fn more_parts() -> std::sync::MutexGuard<'static, BTreeMap<String, bool>> {
    MORE_PARTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps other changes away from the pool between the refill of its Fast
/// mirror half and the next part.
pub(super) struct MoreParts(String);

impl MoreParts {
    pub(super) fn after_refill(pool: &str) -> Self {
        more_parts().insert(pool.to_owned(), false);
        Self(pool.to_owned())
    }

    /// The queue went on during the refill. The next part takes its turn again.
    pub(super) fn take_turn(self) -> Result<tokio::sync::MutexGuard<'static, ()>> {
        let queue = tokio::runtime::Handle::current();
        while !writers::cohort::stopping() {
            let turn = async {
                let turn = crate::apps::backup::CHANGE.lock();
                tokio::time::timeout(std::time::Duration::from_secs(1), turn).await
            };
            if let Ok(turn) = queue.block_on(turn) {
                return Ok(turn);
            }
        }
        Err(unavailable("the server is stopping"))
    }
}

impl Drop for MoreParts {
    fn drop(&mut self) {
        more_parts().remove(&self.0);
    }
}

pub(super) fn acquire_pool_lease(pool: &str, owner: &str) -> Result<PoolLease> {
    let _admission = crate::cloud::UPDATE_GATE
        .try_read()
        .map_err(|_| unavailable(BUSY))?;
    let mut map = pool_owners()
        .lock()
        .map_err(|_| unavailable("pool ownership lock poisoned"))?;
    if let Some((existing, _)) = map.get(pool) {
        scrub_pace::expedite(pool, existing);
        return Err(unavailable(format!(
            "pool {pool} is currently owned by active operation '{existing}'"
        )));
    }
    map.insert(
        pool.to_owned(),
        (owner.to_owned(), std::thread::current().id()),
    );
    super::error_time::changed();
    Ok(PoolLease {
        pool: pool.to_owned(),
        owner: owner.to_owned(),
    })
}

pub(super) fn pool_busy(pool: &str) -> bool {
    let me = std::thread::current().id();
    // Letting go of a silent disk asks whether anything else has the pool.
    let asks = |(owner, thread): &(String, _)| owner == silent_disk::OWNER && *thread == me;
    pool_owners()
        .lock()
        .map(|map| map.get(pool).is_some_and(|by| !asks(by)))
        .unwrap_or(true)
        || between_parts(pool)
}

pub(crate) fn maintenance_running() -> bool {
    pool_owners().lock().map_or(true, |owners| {
        !owners
            .keys()
            .all(|pool| parity::reshape::live::yields(pool))
    }) || !more_parts().is_empty()
}

/// A lock was not free in time. The pools themselves are fine.
pub(crate) const BUSY: &str = "Smart storage is busy. Try again shortly.";

// Distinguish the result of syncfs from failure to start its helper.
pub const SYNC_DONE: u8 = 41;
pub const SYNC_FAILED: u8 = 42;

/// The repair of parity storage after a disk was lost. Only the storage that
/// is being rebuilt is closed for writing.
pub(super) const REPAIR: &str = "smart-parity-repair";
/// Copying newer files from a returned disk.
pub(super) const COPY: &str = "smart-copy-newer";
const CHECKS: [&str; 5] = [
    "smart-pool-scrub",
    "smart-parity-set-scrub",
    REPAIR,
    COPY,
    ready::OWNER,
];

/// A check reads a pool for hours, and preparing new room takes as long.
/// Saving, access changes, new folders and snapshots go on beside both.
/// Changes to disks and homes wait for the end.
pub(super) fn pool_checking(pool: &str) -> bool {
    expand::running(pool)
        || pool_owners().lock().is_ok_and(
            |map| matches!(map.get(pool), Some((owner, _)) if CHECKS.contains(&&**owner)),
        )
}

/// Only a check of its files has this pool.
pub(super) fn pool_reading(pool: &str) -> bool {
    pool_owners().lock().is_ok_and(|map| {
        map.get(pool)
            .is_some_and(|(owner, _)| owner == "smart-pool-scrub")
    })
}

/// An operation prepares this pool's disks for hours, or waits for a failing
/// one. Other changes go on.
pub(crate) fn preparing_disks(pool: &str) -> bool {
    expand::running(pool) || refilling(pool) || replacing(pool) || failing::leaving(pool).is_some()
}

pub(super) fn copies(
    mount: &IntentMount,
    answering: &std::collections::BTreeSet<String>,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut journal = journal::Journal::pin(mount.clone(), false)?;
    journal.review = true;
    covered_disks(&Store::load(journal)?, answering)
}

fn covered_disks(
    s: &Store,
    answering: &std::collections::BTreeSet<String>,
) -> Result<(Vec<String>, Vec<String>)> {
    let (mut covered, mut only_copy) = (Vec::new(), Vec::new());
    for pool in s.enrolled_pools()? {
        let history = s.history(&pool)?;
        let Some(head) = &history.head else { continue };
        // A disk cache omits Local, and a memory snapshot may predate a disk error.
        let intact = |l: &records::Local| {
            l.missing.is_empty()
                && l.damaged.is_empty()
                && l.outdated.is_empty()
                && l.closed.is_empty()
                && l.cache_waiting.is_empty()
                && l.opened.is_empty()
                && l.rebuilding.is_empty()
                && l.filling.is_empty()
        };
        let open = history.settled()
            && !history.destroyed
            && !pool_busy(&pool)
            && !preparing_disks(&pool)
            && failing::refusal(&pool).is_none()
            && !s.has_recorded_job(&pool)?
            && intact(&s.local(&pool, absence::incident(&s.journal, &pool)?)?)
            && head.required.iter().all(|m| {
                answering.contains(&m.disk.id)
                    && m.luks
                        .as_ref()
                        .is_none_or(|c| std::path::Path::new(&c.path()).exists())
            });
        let layout = open
            .then(|| absence::layout_of(&s.journal, &pool, head))
            .flatten()
            .filter(|l| {
                intact(&l.local)
                    && !l.lacks_disk()
                    && l.parity_sets.iter().all(|set| {
                        set.absent().is_empty()
                            && set.groups().all(|(tier, _)| {
                                ssd_tier::md_rebuilt(&parity::span::tier_md_path(
                                    &pool,
                                    &set.home_id,
                                    tier,
                                ))
                            })
                    })
                    && l.fast_mirrors.iter().all(|fm| {
                        fm.saves_on.is_none() && ssd_tier::fast_mirror_rebuilt(&pool, &fm.home_id)
                    })
            });
        for m in &head.required {
            let whole = layout.as_ref().is_some_and(|l| {
                let mut homes = l
                    .homes()
                    .filter(|h| l.home_uses(h, |g| g == m.records_guid))
                    .peekable();
                homes.peek().is_some() && homes.all(|h| l.home_covered(h))
            });
            (if whole { &mut covered } else { &mut only_copy }).push(m.disk.id.clone());
        }
    }
    Ok((covered, only_copy))
}

pub(crate) fn refilling(pool: &str) -> bool {
    pool_owners()
        .lock()
        .is_ok_and(|map| map.get(pool).is_some_and(|(owner, _)| owner == REFILL))
        || between_parts(pool)
}

/// The Fast mirror half of a lost disk is repaired, and its other parts follow.
fn between_parts(pool: &str) -> bool {
    more_parts().get(pool) == Some(&true)
}

pub(super) fn pool_repairing(pool: &str) -> bool {
    pool_owners()
        .lock()
        .is_ok_and(|map| map.get(pool).is_some_and(|(owner, _)| owner == REPAIR))
}

/// Owned by an operation that lets people go on saving in other folders.
pub(super) fn pool_shared(pool: &str) -> bool {
    pool_checking(pool) || disk_move::running(pool) || replacing(pool)
}

pub(super) const REPLACING: &str = "smart-native-replace";
pub(crate) fn replacing(pool: &str) -> bool {
    pool_owners()
        .lock()
        .is_ok_and(|map| map.get(pool).is_some_and(|(owner, _)| owner == REPLACING))
}

pub(super) const PLAN_CHANGED: &str =
    "The pool has changed since you opened this. Check the new plan, then try again.";

pub(super) const POOL_BUSY: &str = "This pool is busy right now. Try again in a minute.";

/// Owned by an operation that nothing else may run beside.
pub(super) fn pool_held(pool: &str) -> bool {
    pool_busy(pool) && !pool_shared(pool)
}

/// This home is read-only until its check has finished.
pub(super) fn home_checking(pool: &str, layout: &Layout, area: &str) -> bool {
    layout.parity_sets.iter().any(|set| {
        set.fs_uuid == area
            && parity::session::paused(pool, &set.home_id) == Some(parity::session::Pause::Checking)
    })
}

/// True when another thread holds this pool's lease; false for the lease holder itself
/// so writer retirement (`Cohort::retire -> activate_at_start`) succeeds under its own lease.
pub(super) fn pool_busy_for_others(pool: &str) -> bool {
    let me = std::thread::current().id();
    pool_owners()
        .lock()
        .map(|map| map.get(pool).is_some_and(|(_, tid)| *tid != me))
        .unwrap_or(true)
}

// Guest-only ordering evidence. A collector forwards each marker to
// the host witness before acknowledging. Never open a socket in release.
#[inline]
pub(super) fn boundary(_event: &str, _index: u64) {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    {
        use std::{
            io::{Read, Write},
            os::unix::net::UnixStream,
            time::Duration,
        };
        if let Ok(mut s) = UnixStream::connect("/root/spf/m1-witness.sock") {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
            let _ = writeln!(s, "boundary {_event} {_index}");
            let _ = s.read_exact(&mut [0u8]);
        }
    }
}

// Pause disposable guests at exact device boundaries for external kills.
fn pause(_name: &str) {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    {
        let marker = format!("/root/spf/pause-{_name}");
        if std::fs::remove_file(marker).is_ok() {
            let waiting = format!("/root/spf/out/wait-{_name}");
            if std::fs::write(&waiting, b"ready").is_ok() {
                for _ in 0..900 {
                    if !std::path::Path::new(&waiting).exists() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
}

// One-shot injection only in the isolated debug fixture.
fn failpoint(_name: &str) -> Result<()> {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    if std::fs::remove_file(format!("/root/spf/fail-{_name}")).is_ok() {
        boundary("injected", 0);
        return Err(unavailable("injected before durability barrier"));
    }
    Ok(())
}

#[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
fn failpoint_sticky(_name: &str) -> Result<()> {
    if std::path::Path::new(&format!("/root/spf/fail-{_name}")).exists() {
        boundary("injected", 0);
        return Err(unavailable("injected persistent failure"));
    }
    Ok(())
}

fn invalid(detail: impl ToString) -> Refusal {
    Refusal("smart-record-invalid", detail.to_string())
}

fn newer() -> Refusal {
    Refusal(
        "pool-newer",
        "This pool was changed by a newer version of enzimOS Server. Install the update again."
            .into(),
    )
}

fn require(condition: bool, detail: &str) -> Result<()> {
    if !condition {
        return Err(invalid(detail));
    }
    Ok(())
}

fn unavailable(e: impl ToString) -> Refusal {
    Refusal("storage-state-unavailable", e.to_string())
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(unavailable)?;
    Ok(data_encoding::HEXLOWER.encode(&bytes))
}

#[cfg(test)]
mod tests;
