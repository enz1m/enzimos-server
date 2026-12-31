//! Reads for the status page that keep nobody waiting for a disk. They hold no
//! storage lock, except for a moment to note or decide something. What was read
//! counts only if storage stayed the same from the beginning to the end.
use super::Result;
use crate::operation::Refusal;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Volumes that are being read can't be removed, so a change lets the reads end
/// first. One that takes longer waits for a disk that doesn't answer.
const ENDS: Duration = Duration::from_secs(3);

/// Changes that made edits wait, and records that began to change.
static CHANGED: AtomicU64 = AtomicU64::new(0);
static OPEN: Mutex<(u64, Vec<(u64, Instant)>)> = Mutex::new((0, Vec::new()));
static ENDED: Condvar = Condvar::new();

fn open() -> MutexGuard<'static, (u64, Vec<(u64, Instant)>)> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Compared while the storage lock is held.
pub(super) fn state() -> (u64, u64) {
    (super::journal::changes(), CHANGED.load(SeqCst))
}

pub(super) fn changed() {
    CHANGED.fetch_add(1, SeqCst);
}

/// Has to run before a change, with the storage lock, so that no read begins.
pub(super) fn let_reads_end() {
    let mut all = open();
    while let Some(rest) = (all.1.iter())
        .filter_map(|(_, since)| ENDS.checked_sub(since.elapsed()))
        .max()
        .filter(|rest| !rest.is_zero())
    {
        all = ENDED
            .wait_timeout(all, rest)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

pub(super) struct Look {
    id: u64,
    began: (u64, u64),
    due: AtomicBool,
    decides: AtomicBool,
}

impl Look {
    /// The caller still holds the storage lock.
    pub(super) fn begin() -> Self {
        let mut all = open();
        all.0 += 1;
        let id = all.0;
        all.1.push((id, Instant::now()));
        Self {
            id,
            began: state(),
            due: AtomicBool::new(false),
            decides: AtomicBool::new(false),
        }
    }

    /// Whether what was read still counts. Asked with the storage lock.
    pub(super) fn counts(&self) -> bool {
        !self.due.load(SeqCst) && !super::journal::writing() && self.began == state()
    }

    /// Nothing is read from now on, so a change doesn't have to wait for it.
    pub(super) fn end(&self) {
        open().1.retain(|(id, _)| *id != self.id);
        ENDED.notify_all();
    }

    pub(super) fn decides(&self) -> bool {
        self.decides.load(SeqCst)
    }

    /// Runs with the storage lock, on nothing older than this read.
    pub(super) fn decide<T>(&self, act: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.counts() {
            return Err(self.refuse());
        }
        self.decides.store(true, SeqCst);
        let done = act();
        self.decides.store(false, SeqCst);
        done
    }

    /// For what needs the storage lock and didn't get it. The read is repeated.
    pub(super) fn refuse(&self) -> Refusal {
        self.due.store(true, SeqCst);
        Refusal("smart-decision-due", super::BUSY.into())
    }
}

impl Drop for Look {
    fn drop(&mut self) {
        self.end();
    }
}
