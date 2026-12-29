//! A disk that never answers keeps every save on it waiting. When its pool can
//! go on without it, the kernel is told to let go of it. From then on it is a
//! missing disk like any other.
use super::linux::mounted;
use super::records::ParitySet;
use super::{IntentMount, Member, Result, Store, absence, crypto, disk_move, journal::Journal};
use super::{invalid, parity, require, ssd_tier, store, unavailable, writers};
use crate::storage::silent;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// A disk that has to start first or repeats a read takes up to a minute.
const AFTER: Duration = Duration::from_secs(150);
/// A disk that others wait for this long may be on its way out as well.
const OTHERS: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// Each disk is let go of only once until the server starts again.
const DONE: &str = "/run/enzimos-server/disconnected-disks";
pub(super) const OWNER: &str = "smart-silent-disk";

/// Pools whose disks or folders a job is changing. It has the lease only after
/// it closed the folders, which can take as long as the disk is silent.
static CHANGING: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) struct Changing(String);

impl Changing {
    pub(super) fn begin(pool: &str) -> Self {
        let mut pools = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        pools.push(pool.to_owned());
        Self(pool.to_owned())
    }

    fn active(pool: &str) -> bool {
        let pools = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        pools.iter().any(|p| p == pool)
    }
}

impl Drop for Changing {
    fn drop(&mut self) {
        let mut pools = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = pools.iter().position(|p| *p == self.0) {
            pools.swap_remove(i);
        }
    }
}

/// Has a thread of its own: nothing else may stop when a disk keeps it waiting.
pub fn watch(mount: &IntentMount) {
    let mut said = None;
    loop {
        std::thread::sleep(LOOK_EVERY);
        let waits = silent::unanswered(OTHERS);
        let Some((disk, _)) = waits.iter().find(|(_, since)| **since >= AFTER) else {
            said = None;
            continue;
        };
        // Several at once point to their controller or cable, not to a disk.
        let alone = waits.len() == 1 && silent::disks().iter().all(|d| d == disk);
        let looked = require(alone, "it is not the only disk that doesn't answer")
            .and_then(|()| look(mount, disk));
        let Err(e) = looked else { continue };
        let why = Some((disk.clone(), e.1));
        if said != why {
            tracing::warn!(
                disk,
                why = why.as_ref().map(|w| &w.1),
                "the silent disk stays connected"
            );
            said = why;
        }
    }
}

fn look(mount: &IntentMount, disk: &str) -> Result<()> {
    let mut journal = Journal::pin(mount.clone(), false)?;
    // Whoever has the storage lock may be waiting for this very disk. So this
    // only reads, and the lease keeps changes to the pool's disks away.
    journal.review = true;
    let s = Store::load(journal)?;
    for pool in s.enrolled_pools()? {
        let head: Option<store::Decision> = s.journal.single(&store::head(&pool))?;
        let Some(head) = head else { continue };
        let Some(m) = head.required.iter().find(|m| only_use(disk, m)) else {
            continue;
        };
        let lease = super::acquire_pool_lease(&pool, OWNER)?;
        let name = Path::new(&m.disk.by_id).file_name().unwrap_or_default();
        let done = Path::new(DONE).join(name);
        require(!done.exists(), "it was let go of before")?;
        require(!Changing::active(&pool), "a job works on this pool")?;
        can_go(&s, &pool, m, &BTreeSet::new())?;
        std::fs::create_dir_all(DONE).map_err(unavailable)?;
        std::fs::write(&done, "").map_err(unavailable)?;
        if !silent::disconnect(disk, AFTER) {
            // It has answered after all, or this is tried again.
            return std::fs::remove_file(&done).map_err(unavailable);
        }
        tracing::warn!(
            "{} ({}) has not answered for minutes and was disconnected, so that saving goes on without it",
            m.disk.model,
            m.disk.serial
        );
        // The pool goes on meanwhile.
        drop(lease);
        return silent::remove(disk).map_err(unavailable);
    }
    Ok(())
}

fn block(path: &str) -> Option<PathBuf> {
    let dev = std::fs::canonicalize(path).ok()?;
    std::fs::canonicalize(Path::new("/sys/class/block").join(dev.file_name()?)).ok()
}

/// Whether this is the disk of that member and holds nothing but its two
/// partitions.
fn only_use(disk: &str, m: &Member) -> bool {
    let Ok(parent) = m.connected_disk() else {
        return false;
    };
    let Some(dir) = block(&parent.by_id).filter(|d| d.ends_with(disk)) else {
        return false;
    };
    let records = format!("/dev/disk/by-partuuid/{}", m.records_guid);
    let own: Option<BTreeSet<PathBuf>> =
        [records, crypto::raw(m)].iter().map(|p| block(p)).collect();
    let mut parts = BTreeSet::new();
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if entry.path().join("partition").exists() {
            parts.insert(entry.path());
        }
    }
    let unused = std::fs::read_dir(dir.join("holders")).is_ok_and(|mut h| h.next().is_none());
    unused && own.is_some_and(|own| own.len() == 2 && own == parts)
}

/// Fails unless every folder of the pool stays open without this disk. The
/// `closed` homes only wait for a check because of its errors.
pub(super) fn can_go(
    s: &Store,
    pool: &str,
    disk: &Member,
    closed: &BTreeSet<String>,
) -> Result<()> {
    let h = s.history(pool)?;
    let head = h.head.as_ref().ok_or_else(|| invalid("no decision"))?;
    let alone = s.survivable(pool, &h)?
        && !super::pool_shared(pool)
        && disk_move::open_job(s, pool)?.is_none()
        && s.fast_mirror_replacement(pool)?.is_none()
        && parity::rebuild::pending(&s.journal, pool)?.is_none();
    require(alone, "a job works on this pool")?;
    let mut layout = absence::known_layout(&s.journal, pool)?
        .ok_or_else(|| invalid("the layout of the pool is not known"))?;
    layout.local.damaged.retain(|home| !closed.contains(home));
    let whole = head.required.iter().all(absence::attached)
        && absence::incident(&s.journal, pool)?.is_empty()
        && layout.local.missing.is_empty();
    require(whole, "another disk of the pool is missing")?;
    let mut sets = layout
        .parity_sets
        .iter()
        .filter(|set| !layout.home_given_up(&set.fs_uuid));
    let preparing = sets.clone().any(|set| set.ready.is_some());
    require(!preparing, "a folder is still being prepared")?;
    for home in layout.homes().filter(|h| !layout.home_given_up(h)) {
        let root = writers::home_mount_path(pool, &layout, home)?;
        require(mounted(&root, home, 5)?, "a folder is closed")?;
    }
    let free = |set: &ParitySet| parity::session::free(pool, &set.home_id);
    require(sets.all(free), "a check of a folder may be waiting for it")?;
    let lost = BTreeSet::from([disk.records_guid.clone()]);
    let mut stay = layout
        .members
        .iter()
        .filter(|m| m.records_guid != disk.records_guid);
    stay.try_for_each(crypto::verify_mapper)?;
    let proven = |set: &_| parity::session::would_go_on(&s.journal, pool, set, &disk.records_guid);
    if let Some(waits) = s.would_wait_for(pool, &layout, &lost, proven)? {
        return Err(invalid(format!("the pool would wait for it: {waits:?}")));
    }
    // The records may not know yet that md has just dropped another disk.
    for fm in &layout.fast_mirrors {
        let uses = !fm.ssd_side.is_disjoint(&lost) || !fm.hdd_side.is_disjoint(&lost);
        require(
            !uses || ssd_tier::settled_without(pool, fm, &layout.members, &lost, &s.journal)?,
            "a Fast mirror needs it",
        )?;
    }
    let mut caches = layout.cache_attachments.iter();
    require(
        caches.all(|ca| ssd_tier::other_cache_ssd_works(pool, ca, &disk.records_guid)),
        "a cache needs it",
    )
}
