//! An append-only local decision is the commit point. A head can lag
//! after a crash. It must never point outside the verified log.
use super::assembly::{self, Assembly, MemberState};
pub use super::journal::IntentMount;
use super::journal::Journal;
use super::media::RecordDisk;
use super::records::{
    Layout, MAX_BODY, MAX_EPOCH, Member, Revision, VERSION, digest, encode, hash,
};
use super::{Result, invalid, nonce, require};
use crate::operation::valid_id;
use crate::storage::valid_name;
use enzimos_server_protocol::{SmartGrant, SmartOperation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Decision {
    pub revision: Revision,
    pub required: Vec<Member>,
    pub retired: Vec<Member>,
    /// Retired members whose disks may be erased and used elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<String>,
}

impl Decision {
    pub(super) fn absent(&self) -> impl Iterator<Item = &Member> {
        self.required
            .iter()
            .filter(|m| crate::storage::silent::gone(&m.disk.by_id) && !super::absence::attached(m))
    }

    /// Retired members this pool still depends on. The disks of the others may
    /// be in use elsewhere, or be erased at this moment.
    pub(super) fn kept(&self) -> impl Iterator<Item = &Member> {
        self.retired
            .iter()
            .filter(|m| !self.released.contains(&m.records_guid))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Intent {
    decision: Decision,
    operation: SmartOperation,
    supersedes: Option<String>,
    plan_digest: String,
}

#[derive(Debug, Serialize, Deserialize)]
enum Event {
    Enrolled {
        pool: String,
        installation: String,
    },
    Origin(Box<Decision>),
    Begin(Box<Intent>),
    Abort(String),
    Decide(String),
    Done(String),
    Destroy {
        revision: Revision,
        plan_digest: String,
    },
}

#[derive(Default)]
pub(super) struct History {
    pub pool: String,
    pub installation: String,
    pub head: Option<Decision>,
    pub origin: Option<Decision>,
    pub destroyed: bool,
    pending: Option<Intent>,
    import_excluded: Vec<Member>,
    // Retain the last data decision across owner-only membership changes.
    last_change: Option<(SmartOperation, String, Revision)>,
    pub(super) unfinished: bool,
    pub(super) previous: Option<Decision>,
    pub(super) last_abort: Option<Decision>,
    decisions: BTreeMap<String, Revision>,
    pub(super) discards: BTreeSet<String>,
    aborts: BTreeMap<String, Revision>,
    enrolled: bool,
}

impl History {
    fn excluded(&self) -> impl Iterator<Item = &Member> {
        self.import_excluded.iter().filter(|m| {
            !self.destroyed
                && self
                    .head
                    .as_ref()
                    .is_some_and(|head| head.kept().any(|kept| kept == *m))
        })
    }

    pub(super) fn has_excluded(&self) -> bool {
        self.excluded().next().is_some()
    }

    pub(super) fn check_excluded(&self) -> Result<()> {
        if let Some(m) = self.excluded().find(|m| !super::found::disconnected(m)) {
            return Err(invalid(format!(
                "Turn the server off and disconnect {} ({}). Keep it unplugged until replacement is complete.",
                m.disk.model, m.disk.serial
            )));
        }
        Ok(())
    }

    pub(super) fn decided_job(&self, job: &super::jobs::Job) -> bool {
        let Some(base) = job.base.as_ref() else {
            return false;
        };
        self.last_change.as_ref().is_some_and(|(op, plan, r)| {
            *op == job.operation
                && plan == &job.plan_digest
                && r.generation == base.generation + 1
                && r.parent.as_ref() == Some(&base.digest)
                && r.pool == job.pool
        })
    }

    /// What the pool's previous server left in the slots: the imported revision
    /// on its members, older ones on the disks it had already removed.
    pub(super) fn inherited(&self, disk: &Member, r: &Revision) -> bool {
        self.origin.as_ref().is_some_and(|o| {
            o.required.contains(disk) && *r == o.revision
                || o.retired.contains(disk)
                    && r.pool == o.revision.pool
                    && r.generation < o.revision.generation
        })
    }

    pub(super) fn preparing(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn settled(&self) -> bool {
        !self.unfinished && self.pending.is_none()
    }
    pub fn tip(&self) -> Option<&Revision> {
        self.head.as_ref().map(|d| &d.revision)
    }
    pub fn decided(&self, r: &Revision) -> bool {
        self.decisions.get(&r.txid) == Some(r)
    }
    pub fn aborted(&self, r: &Revision) -> bool {
        self.aborts.get(&r.txid) == Some(r)
    }

    fn apply(&mut self, event: Event) -> Result<()> {
        require(!self.destroyed, "event after destruction")?;
        if !self.enrolled {
            require(
                matches!(event,Event::Enrolled{pool,installation} if pool==self.pool&&installation==self.installation),
                "missing local enrollment",
            )?;
            self.enrolled = true;
            return Ok(());
        }
        match event {
            Event::Enrolled { .. } => return Err(invalid("duplicate enrollment")),
            Event::Origin(d) => {
                d.revision.validate()?;
                require(
                    self.origin.is_none()
                        && self.head.is_none()
                        && self.pending.is_none()
                        && d.revision.pool == self.pool
                        && d.revision.installation != self.installation,
                    "invalid import anchor",
                )?;
                self.origin = Some(*d);
            }
            Event::Begin(intent) => {
                let r = &intent.decision.revision;
                let parent = self
                    .tip()
                    .or_else(|| self.origin.as_ref().map(|d| &d.revision));
                require(
                    (intent.operation == SmartOperation::SmartPoolImport)
                        == (self.head.is_none() && self.origin.is_some()),
                    "import operation differs",
                )?;
                r.validate()?;
                require(
                    self.pending.is_none()
                        && if self.unfinished {
                            intent.operation == SmartOperation::SmartPoolAdjudicate
                                && self
                                    .tip()
                                    .is_some_and(|r| intent.supersedes.as_ref() == Some(&r.txid))
                        } else {
                            intent.supersedes.is_none()
                        }
                        && r.pool == self.pool
                        && r.installation == self.installation
                        && hash(&intent.plan_digest)
                        && r.generation == parent.map_or(1, |p| p.generation + 1)
                        && self.tip().is_none_or(|p| r.grant_epoch >= p.grant_epoch)
                        && r.parent == parent.map(|p| p.digest.clone())
                        && !self.decisions.contains_key(&r.txid)
                        && !self.aborts.contains_key(&r.txid),
                    "broken transaction chain",
                )?;
                self.pending = Some(*intent);
            }
            Event::Abort(id) => {
                let intent = self
                    .pending
                    .take()
                    .ok_or_else(|| invalid("abort without intent"))?;
                require(intent.decision.revision.txid == id, "wrong abort")?;
                self.aborts.insert(id, intent.decision.revision.clone());
                self.last_abort = Some(intent.decision);
            }
            Event::Decide(id) => {
                let intent = self
                    .pending
                    .take()
                    .ok_or_else(|| invalid("decision without intent"))?;
                require(intent.decision.revision.txid == id, "wrong decision")?;
                if intent.operation == SmartOperation::SmartPoolImport
                    && let Some(origin) = &self.origin
                {
                    self.import_excluded = origin
                        .required
                        .iter()
                        .filter(|m| intent.decision.retired.contains(m))
                        .cloned()
                        .collect();
                }
                self.decisions.insert(id, intent.decision.revision.clone());
                if intent.operation == SmartOperation::SmartFastDiscard {
                    self.discards.insert(intent.plan_digest.clone());
                }
                if intent.operation != SmartOperation::SmartPoolAdjudicate {
                    self.last_change = Some((
                        intent.operation,
                        intent.plan_digest,
                        intent.decision.revision.clone(),
                    ));
                }
                self.last_abort = None;
                self.previous = self.head.replace(intent.decision);
                self.unfinished = true;
            }
            Event::Done(id) => {
                require(
                    self.unfinished && self.tip().is_some_and(|r| r.txid == id),
                    "wrong completion",
                )?;
                self.previous = None;
                self.unfinished = false;
            }
            Event::Destroy {
                revision,
                plan_digest,
            } => {
                require(
                    !self.unfinished
                        && self.pending.is_none()
                        && hash(&plan_digest)
                        && self.tip() == Some(&revision),
                    "stale destruction",
                )?;
                self.destroyed = true;
            }
        }
        Ok(())
    }
}

/// Whether the pool was deleted. The loss watcher asks without the lock.
pub(super) fn deleted(j: &Journal, pool: &str) -> Result<bool> {
    let mut deleted = false;
    j.read_frames(&log(pool), |e| {
        deleted |= matches!(e, Event::Destroy { .. });
        Ok(())
    })?;
    Ok(deleted)
}

/// A session holds the cross-process lock. Drop it before invoking consumers.
/// There is no open-or-create fallback on a missing or damaged installation.
pub struct Store {
    pub(super) journal: Journal,
    #[cfg(test)]
    pub(super) stop: Option<&'static str>,
    installation: String,
    /// Areas a check already scrubbed without holding the store.
    pub(super) scrubbed: std::collections::BTreeSet<String>,
}

/// Immutable cached pool snapshot for strictly zero-probe preview queries.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CachedLayoutSnapshot {
    pub revision: Revision,
    pub layout: Layout,
    pub captured_at: i64,
    #[serde(default)]
    pub has_pending_job: bool,
}

/// Generation-bound cached VG free-extent witness.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CachedFreeExtents {
    pub revision_digest: String,
    pub generation: u64,
    pub captured_at: i64,
    pub extents: std::collections::BTreeMap<String, u64>,
}

static PREVIEW_LAYOUT_CACHE: std::sync::OnceLock<
    std::sync::RwLock<std::collections::BTreeMap<String, CachedLayoutSnapshot>>,
> = std::sync::OnceLock::new();
static PREVIEW_LEDGER_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<super::ledger::AdmissionLedger>>,
> = std::sync::OnceLock::new();
static PREVIEW_DISK_PERF_CACHE: std::sync::OnceLock<
    std::sync::RwLock<
        std::collections::BTreeMap<
            String,
            std::collections::BTreeMap<String, super::preview::DiskPerf>,
        >,
    >,
> = std::sync::OnceLock::new();
static PREVIEW_FREE_EXTENTS_CACHE: std::sync::OnceLock<
    std::sync::RwLock<std::collections::BTreeMap<String, CachedFreeExtents>>,
> = std::sync::OnceLock::new();

pub(super) fn cache_disk_perf(
    pool: &str,
    perf: std::collections::BTreeMap<String, super::preview::DiskPerf>,
) {
    let map = PREVIEW_DISK_PERF_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    if let Ok(mut guard) = map.write() {
        guard.insert(pool.to_owned(), perf);
    }
}

pub(super) fn get_cached_disk_perf(
    pool: &str,
) -> std::collections::BTreeMap<String, super::preview::DiskPerf> {
    let map = PREVIEW_DISK_PERF_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    map.read()
        .ok()
        .and_then(|g| g.get(pool).cloned())
        .unwrap_or_default()
}

pub(super) fn cache_free_extents(
    pool: &str,
    revision_digest: &str,
    generation: u64,
    captured_at: i64,
    extents: std::collections::BTreeMap<String, u64>,
) {
    let map = PREVIEW_FREE_EXTENTS_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    if let Ok(mut guard) = map.write() {
        guard.insert(
            pool.to_owned(),
            CachedFreeExtents {
                revision_digest: revision_digest.to_owned(),
                generation,
                captured_at,
                extents,
            },
        );
    }
}

/// Whether the disks of a pool may be asked now. For the same layout, a failed
/// answer isn't asked for again at every look.
pub(super) fn may_measure(pool: &str, digest: &str, now: i64, retry: i64) -> bool {
    static LAST: std::sync::Mutex<std::collections::BTreeMap<String, (String, i64)>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let due = last
        .get(pool)
        .is_none_or(|(asked, at)| asked != digest || !(0..retry).contains(&(now - at)));
    if due {
        last.insert(pool.to_owned(), (digest.to_owned(), now));
    }
    due
}

pub(super) fn invalidate_free_extents(pool: &str) {
    if let Some(m) = PREVIEW_FREE_EXTENTS_CACHE.get()
        && let Ok(mut guard) = m.write()
    {
        guard.remove(pool);
    }
}

pub(super) fn get_cached_free_extents(
    pool: &str,
    expected_digest: &str,
    expected_generation: u64,
) -> std::collections::BTreeMap<String, u64> {
    let map = PREVIEW_FREE_EXTENTS_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    map.read()
        .ok()
        .and_then(|g| g.get(pool).cloned())
        .filter(|c| c.revision_digest == expected_digest && c.generation == expected_generation)
        .map(|c| c.extents)
        .unwrap_or_default()
}

pub(super) fn set_cached_pool_pending_job(pool: &str, pending: bool) {
    if pending {
        invalidate_free_extents(pool);
    }
    let map = PREVIEW_LAYOUT_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    if let Ok(mut guard) = map.write()
        && let Some(snap) = guard.get_mut(pool)
    {
        snap.has_pending_job = pending;
    }
}

pub(super) fn cache_layout_snapshot(
    pool: &str,
    revision: &Revision,
    layout: &Layout,
    captured_at: i64,
    has_pending_job: bool,
) {
    // Invalidate cached free-extent witness whenever the layout revision advances.
    if let Some(m) = PREVIEW_FREE_EXTENTS_CACHE.get()
        && let Ok(mut g) = m.write()
        && let Some(cur) = g.get(pool)
        && (cur.revision_digest != revision.digest || cur.generation != revision.generation)
    {
        g.remove(pool);
    }
    let map = PREVIEW_LAYOUT_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    if let Ok(mut guard) = map.write() {
        guard.insert(
            pool.to_owned(),
            CachedLayoutSnapshot {
                revision: revision.clone(),
                layout: layout.clone(),
                captured_at,
                has_pending_job,
            },
        );
    }
}

pub(super) fn get_cached_layout_snapshot(pool: &str) -> Option<CachedLayoutSnapshot> {
    let map = PREVIEW_LAYOUT_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    map.read().ok().and_then(|g| g.get(pool).cloned())
}

pub(super) fn evict_cached_layout_snapshot(pool: &str) {
    let map = PREVIEW_LAYOUT_CACHE.get_or_init(|| std::sync::RwLock::new(Default::default()));
    if let Ok(mut guard) = map.write() {
        guard.remove(pool);
    }
    if let Some(m) = PREVIEW_DISK_PERF_CACHE.get()
        && let Ok(mut g) = m.write()
    {
        g.remove(pool);
    }
    if let Some(m) = PREVIEW_FREE_EXTENTS_CACHE.get()
        && let Ok(mut g) = m.write()
    {
        g.remove(pool);
    }
}

pub(super) fn cache_ledger(ledger: &super::ledger::AdmissionLedger) {
    let cell = PREVIEW_LEDGER_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(mut guard) = cell.write() {
        *guard = Some(ledger.clone());
    }
}

pub(super) fn get_cached_ledger() -> Option<super::ledger::AdmissionLedger> {
    let cell = PREVIEW_LEDGER_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    cell.read().ok().and_then(|g| g.clone())
}

impl Store {
    /// Bounded retry when reacquiring Store after unlocked long-running work.
    #[track_caller]
    pub(super) fn open_wait(mount: IntentMount, timeout: std::time::Duration) -> Result<Self> {
        Self::load(Journal::open_wait(mount, timeout)?)
    }
}

/// The store while its lock is given up for long work on disks.
pub(super) struct Away<'a>(&'a mut Store);

impl Away<'_> {
    /// Edits go on during this, so only for records that no edit depends on.
    pub(super) fn record<T: serde::Serialize>(&mut self, path: &str, value: &T) -> Result<()> {
        self.back(false)?;
        let done = self.0.journal.replace(path, value);
        self.0.journal.leave()?;
        done
    }

    /// Others may hold the lock for hours, and giving up would throw away
    /// hours of work. So this waits until it is free or the server stops.
    #[track_caller]
    fn back(&mut self, quiet: bool) -> Result<()> {
        let start = std::time::Instant::now();
        loop {
            match self
                .0
                .journal
                .enter(std::time::Duration::from_secs(20), quiet)
            {
                Ok(()) => return Ok(()),
                Err(e)
                    if super::writers::cohort::stopping()
                        || e.1 != super::BUSY
                            && start.elapsed() > super::pool_check::STORE_WAIT =>
                {
                    return Err(e);
                }
                // Each quiet try pauses every save, so give saves a break.
                Err(e) if quiet && e.1 == super::BUSY => {
                    std::thread::sleep(std::time::Duration::from_secs(10))
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
            }
        }
    }
}

impl Store {
    /// Runs long work on disks without the lock, so all other storage stays
    /// usable. The caller holds the pool's lease, has recorded the job, and
    /// afterwards reads the layout again: other changes may have been made.
    #[track_caller]
    pub(super) fn unlocked<T>(&mut self, work: impl FnOnce(&mut Away) -> Result<T>) -> Result<T> {
        self.journal.leave()?;
        let mut away = Away(self);
        let done = work(&mut away);
        let back = away.back(true);
        let done = done?;
        back?;
        Ok(done)
    }
}

#[test]
fn long_work_leaves_the_records_to_others() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    let other = std::fs::File::open(dir.path()).unwrap();
    store
        .unlocked(|away| {
            other.try_lock().unwrap();
            assert!(away.0.journal.pools().is_err());
            other.unlock().unwrap();
            away.record("progress", &1u32)?;
            other.try_lock().unwrap();
            other.unlock().unwrap();
            Ok(())
        })
        .unwrap();
    assert!(other.try_lock().is_err());
    assert_eq!(store.journal.single::<u32>("progress").unwrap(), 1);
}

impl Store {
    #[track_caller]
    pub fn initialize(mount: IntentMount) -> Result<Self> {
        let journal = Journal::open(mount)?;
        journal.initialize()?;
        Self::load(journal)
    }

    #[track_caller]
    pub(super) fn for_dispatch(mount: IntentMount) -> Result<Self> {
        Self::load(Journal::for_dispatch(mount)?)
    }

    #[track_caller]
    pub(super) fn for_permits(mount: IntentMount, first: bool) -> Result<Self> {
        Self::load(Journal::for_permits(mount, first)?)
    }

    pub(super) fn for_writers(mount: IntentMount) -> Result<Self> {
        Self::load(Journal::for_writers(mount)?)
    }

    #[track_caller]
    pub fn open(mount: IntentMount) -> Result<Self> {
        Self::load(Journal::open(mount)?)
    }

    #[track_caller]
    pub(super) fn until_change(mount: IntentMount) -> Result<Self> {
        Self::load(Journal::until_change(mount)?)
    }

    /// The caller mounts @storage-intents read-only with log replay disabled.
    /// No transaction, checkpoint or orphan cleanup is allowed in this view.
    #[track_caller]
    pub fn rescue(
        mount: IntentMount,
        pool: &str,
    ) -> Result<Vec<enzimos_server_protocol::SmartArea>> {
        Self::load(Journal::open_mode(mount, true)?)?.activate(pool, true)
    }

    #[track_caller]
    pub fn recovered(
        mount: IntentMount,
        pool: &str,
    ) -> Result<Vec<enzimos_server_protocol::SmartArea>> {
        Self::load(Journal::open_mode(mount, true)?)?.activate_view(pool, true, true)
    }

    #[track_caller]
    pub(super) fn review_policy(mount: IntentMount) -> Result<Self> {
        let mut journal = Journal::for_dispatch(mount)?;
        journal.review = true;
        Self::load(journal)
    }

    #[track_caller]
    pub(crate) fn review(mount: IntentMount) -> Result<Self> {
        Self::review_within(mount, std::time::Duration::from_secs(20))
    }

    #[track_caller]
    pub(crate) fn review_within(mount: IntentMount, budget: std::time::Duration) -> Result<Self> {
        Self::load(Journal::for_review(mount, budget)?)
    }

    pub(super) fn load(journal: Journal) -> Result<Self> {
        journal.verify_dirs()?;
        let installation: String = journal.single("installation")?;
        require(valid_id(&installation), "invalid installation identity")?;
        Ok(Self {
            journal,
            #[cfg(test)]
            stop: None,
            installation,
            scrubbed: Default::default(),
        })
    }

    pub fn sweep_staging(&self) {
        if let Err(e) = self.journal.sweep() {
            tracing::warn!(%e, "unfinished Smart Pool file cleanup");
        }
    }

    pub fn installation(&self) -> &str {
        &self.installation
    }
    pub fn replenish(&mut self) -> Result<()> {
        self.journal.replenish()
    }

    #[cfg(test)]
    pub(super) fn fixture(path: &std::path::Path, init: bool) -> Result<Self> {
        let journal = Journal::fixture(path);
        if init {
            journal.initialize()?;
        }
        Self::load(journal)
    }

    /// Enroll only a locally generated pool ID. An import needs a
    /// separate owner decision and explicit grant mapping.
    #[cfg(test)]
    pub fn new_pool(&mut self) -> Result<String> {
        self.enroll(
            nonce()?,
            &serde_json::json!({"request":{"name":"pool"}}),
            None,
        )
    }

    pub(super) fn enroll(
        &self,
        pool: String,
        plan: &serde_json::Value,
        origin: Option<&Decision>,
    ) -> Result<String> {
        require(valid_id(&pool), "invalid pool ID")?;
        let staged = self.journal.stage(&pool)?;
        let mut events = vec![Event::Enrolled {
            pool: pool.clone(),
            installation: self.installation.clone(),
        }];
        if let Some(origin) = origin {
            events.push(Event::Origin(Box::new(origin.clone())));
        }
        staged.stage_pool(&pool, &events, plan)?;
        self.journal.publish(&staged, &pool)?;
        Ok(pool)
    }
    pub(super) fn enroll_import(&self, origin: &Decision, name: &str) -> Result<()> {
        self.enroll(
            origin.revision.pool.clone(),
            &serde_json::json!({"request":{"name":name}}),
            Some(origin),
        )
        .map(drop)
    }

    pub(super) fn history(&self, pool: &str) -> Result<History> {
        require(valid_id(pool), "bad pool id")?;
        self.journal.verify_pool(pool)?;
        let mut h = History {
            pool: pool.into(),
            installation: self.installation.clone(),
            ..History::default()
        };
        self.journal.scan(&log(pool), |e| h.apply(e))?;
        require(h.enrolled, "no enrollment")?;
        let cached: Option<Decision> = self.journal.single(&head(pool))?;
        if cached != h.head {
            require(
                h.unfinished && cached == h.previous,
                "head outside decision chain",
            )?;
        }
        self.journal.reconcile_intents(|id| {
            h.aborts.contains_key(id)
                || (h.decisions.contains_key(id)
                    && !(h.unfinished && h.tip().is_some_and(|r| r.txid == id)))
        })?;
        Ok(h)
    }

    /// Locally enrolled IDs only. Read each pool independently so damage
    /// to one history cannot authorize or prevent replay of a different one.
    pub fn enrolled_pools(&self) -> Result<Vec<String>> {
        self.journal.pools()
    }

    /// The caller must scan for duplicates as well as these expected devices.
    /// No member of a destroyed pool should be opened for automatic assembly.
    pub fn expected_members(&self, pool: &str) -> Result<Vec<Member>> {
        let h = self.history(pool)?;
        require(!h.destroyed, "pool destroyed")?;
        Ok(h.head.map(|d| d.required).unwrap_or_default())
    }

    /// Boot never guesses from the largest generation seen on media.
    /// No consumer may run until this returns Ready and its own checks pass.
    pub fn assemble(&mut self, pool: &str, devices: &[RecordDisk]) -> Result<Assembly> {
        let mut h = self.history(pool)?;
        if let Some(intent) = &h.pending {
            let tx = intent.decision.revision.txid.clone();
            self.journal.append(&log(pool), &Event::Abort(tx.clone()))?;
            self.journal.close_intent(&tx)?;
            h.apply(Event::Abort(tx))?;
        }
        if !h.destroyed {
            let grants = self.grants()?;
            require(
                h.tip().is_none_or(|r| r.grant_epoch <= grants.epoch),
                "account ledger older than disk decision",
            )?;
        }
        let result = assembly::assemble(&h, devices)?;
        if h.unfinished
            && let Assembly::Ready { revision, .. } = &result
        {
            for disk in devices {
                disk.sync()?;
            }
            // The previous head remains valid until every required slot
            // agrees. A cut on either side of this write can replay Decide.
            super::boundary("reconciled", revision.generation);
            self.journal.replace(&head(pool), &h.head)?;
            super::boundary("replay-head", revision.generation);
            self.journal
                .append(&log(pool), &Event::Done(revision.txid.clone()))?;
            self.journal.close_intent(&revision.txid)?;
        }
        if matches!(result, Assembly::Ready { .. })
            && let Some(job) = self.pending_job(pool)?
        {
            return Ok(Assembly::Fenced(job.id));
        }
        Ok(result)
    }

    /// Derive the only admissible adjudication from a verified survivor.
    /// The owner reviews this exact revision, survivor set and layout.
    /// This does not start a degraded filesystem or establish data freshness.
    pub fn resolution(&self, pool: &str, survivors: &[RecordDisk]) -> Result<(Revision, Layout)> {
        let h = self.history(pool)?;
        require(!h.destroyed && h.pending.is_none(), "unavailable decision")?;
        assembly::unique(survivors)?;
        let head = h.head.as_ref().ok_or_else(|| invalid("no decision"))?;
        let mut layout = None;
        for disk in survivors {
            require(
                head.required.contains(&disk.member),
                "not a surviving member",
            )?;
            let index = assembly::inspect(&h, disk)?
                .current
                .ok_or_else(|| invalid("no verified survivor slot"))?;
            let super::media::Slot::Valid(header) = disk.slot(index)? else {
                return Err(invalid("survivor changed"));
            };
            let bytes = disk.body(index, &header)?;
            require(
                header.revision == head.revision && digest(&bytes) == head.revision.digest,
                "survivor diverged",
            )?;
            if layout.is_none() {
                let mut body: Layout = super::records::decode(&bytes)?;
                require(
                    body.members == head.required && body.retired == head.retired,
                    "decision membership differs",
                )?;
                body.members.retain(|member| {
                    if survivors.iter().any(|d| &d.member == member) {
                        true
                    } else {
                        body.retired.push(member.clone());
                        false
                    }
                });
                self.with_new_mirror_side(pool, &mut body)?;
                layout = Some(body);
            }
        }
        Ok((
            head.revision.clone(),
            layout.ok_or_else(|| invalid("no survivor"))?,
        ))
    }

    /// The caller supplies the revision reviewed with the plan. Every
    /// member retained in the proposed membership must acknowledge prepare.
    pub fn commit(
        &mut self,
        pool: &str,
        expected: Option<&Revision>,
        operation: SmartOperation,
        plan_digest: &str,
        layout: &Layout,
        devices: &[RecordDisk],
    ) -> Result<Revision> {
        require(self.pending_job(pool)?.is_none(), "pool has an active job")?;
        self.commit_layout(pool, expected, operation, plan_digest, layout, devices)
    }

    pub(super) fn commit_layout(
        &mut self,
        pool: &str,
        expected: Option<&Revision>,
        operation: SmartOperation,
        plan_digest: &str,
        layout: &Layout,
        devices: &[RecordDisk],
    ) -> Result<Revision> {
        self.journal.admit()?;
        self.write_layout(pool, expected, operation, plan_digest, layout, devices)
    }

    // Restoring access and recording writer epochs must work on released space.
    pub(super) fn maintain_layout(
        &mut self,
        base: &Revision,
        operation: SmartOperation,
        plan_digest: &str,
        layout: &Layout,
        devices: &[RecordDisk],
    ) -> Result<Revision> {
        require(
            self.pending_job(&base.pool)?.is_none(),
            "pool has an active job",
        )?;
        self.write_layout(
            &base.pool,
            Some(base),
            operation,
            plan_digest,
            layout,
            devices,
        )
    }

    fn write_layout(
        &mut self,
        pool: &str,
        expected: Option<&Revision>,
        operation: SmartOperation,
        plan_digest: &str,
        layout: &Layout,
        devices: &[RecordDisk],
    ) -> Result<Revision> {
        let h = self.history(pool)?;
        let owner = operation == SmartOperation::SmartPoolAdjudicate;
        require(
            !h.destroyed && (!h.unfinished || owner) && h.pending.is_none() && h.tip() == expected,
            "stale plan or unfinished transaction",
        )?;
        require(
            hash(plan_digest) && operation != SmartOperation::SmartPoolDestroy,
            "invalid reviewed plan",
        )?;
        require(
            (matches!(
                operation,
                SmartOperation::SmartPoolCreate | SmartOperation::SmartPoolImport
            )) == expected.is_none()
                && (operation == SmartOperation::SmartPoolImport)
                    == (expected.is_none() && h.origin.is_some()),
            "unexpected creation",
        )?;
        let mut survivors;
        let layout = if owner {
            let (prior, approved) = self.resolution(pool, devices)?;
            require(
                Some(&prior) == expected && *layout == approved,
                "adjudication must preserve survivor layout",
            )?;
            survivors = approved;
            if let Some(job) = super::parity::rebuild::pending(&self.journal, pool)?
                && let Some(homes) = job.decision_homes(
                    &survivors,
                    &super::absence::incident(&self.journal, pool)?,
                    plan_digest,
                )
            {
                super::parity::rebuild::bypass_caches(&mut survivors, homes)?;
            }
            &survivors
        } else {
            layout
        };
        layout.validate(&self.installation)?;
        assembly::unique(devices)?;
        let (old, retired) = h
            .head
            .as_ref()
            .or(h.origin.as_ref())
            .map_or((&[][..], &[][..]), |d| {
                (d.required.as_slice(), d.retired.as_slice())
            });
        assembly::transition(old, retired, layout)?;
        let added = layout.members.iter().filter(|m| !old.contains(m)).count();
        let removed = old.iter().filter(|m| !layout.members.contains(m)).count();
        use SmartOperation::*;
        require(
            match operation {
                SmartPoolCreate => true,
                SmartPoolImport => added == 0,
                SmartPoolDiskAdd => added > 0 && removed == 0,
                SmartPoolDiskRemove | SmartPoolAdjudicate => added == 0,
                SmartPoolDiskReplace | SmartPoolDiskRejoin => added <= 1 && removed <= 1,
                _ => added == 0 && removed == 0,
            },
            "operation cannot change this membership",
        )?;
        // Only the decision to go on without a missing disk leaves its parts
        // in the layout, because they are rebuilt from there.
        require(
            owner
                || operation == SmartPoolImport
                || layout
                    .retired
                    .iter()
                    .filter(|m| !retired.contains(m))
                    .all(|m| !super::topology::member_in_use(layout, &m.records_guid)),
            "this disk still holds files of the pool",
        )?;
        require(
            devices.len() == layout.members.len(),
            "required disk count differs",
        )?;
        if operation == SmartPoolImport {
            require(
                old.iter()
                    .filter(|m| !layout.members.contains(m))
                    .all(super::found::disconnected),
                "A disk left out of the import is connected",
            )?;
        }
        let mut targets = Vec::new();
        for m in &layout.members {
            let d = devices
                .iter()
                .find(|d| &d.member == m)
                .ok_or_else(|| invalid("missing required disk"))?;
            if operation == SmartPoolImport {
                let origin = h.origin.as_ref().ok_or_else(|| invalid("missing origin"))?;
                let (index, original) = super::adoption::foreign(d, &origin.revision, Some(&h))?;
                require(
                    original.members == origin.required
                        && original.retired == origin.retired
                        && super::found::project(&original, &layout.members)? == *layout,
                    "import differs from disk",
                )?;
                targets.push((d, 1 - index));
                continue;
            }
            let observed = assembly::inspect(&h, d)?;
            let slot = if old.contains(m) {
                require(
                    observed.state == MemberState::Current || owner,
                    "expected decided member",
                )?;
                1 - observed.current.ok_or_else(|| invalid("no current slot"))?
            } else {
                require(
                    observed.state == MemberState::Stale,
                    "unexpected new member history",
                )?;
                d.check_new(&h)?;
                0
            };
            targets.push((d, slot));
        }
        let bytes = encode(layout)?;
        require(bytes.len() <= MAX_BODY, "pool records full")?;
        let parent = expected.or_else(|| h.origin.as_ref().map(|d| &d.revision));
        let generation = parent.map_or(1, |r| r.generation + 1);
        let grant_epoch = self.grants()?.epoch;
        require(
            expected.is_none_or(|r| r.grant_epoch <= grant_epoch),
            "account ledger rollback",
        )?;
        let revision = Revision {
            grant_epoch,
            pool: pool.into(),
            installation: self.installation.clone(),
            generation,
            writer_epoch: generation,
            txid: nonce()?,
            parent: parent.map(|p| p.digest.clone()),
            digest: digest(&bytes),
            min_reader: VERSION,
            min_writer: VERSION,
        };
        revision.validate()?;
        let intent = Intent {
            decision: Decision {
                revision: revision.clone(),
                required: layout.members.clone(),
                retired: layout.retired.clone(),
                released: layout.released(),
            },
            operation,
            supersedes: h.tip().filter(|_| h.unfinished).map(|r| r.txid.clone()),
            plan_digest: plan_digest.into(),
        };
        // A second interruption must never leave the cached head two
        // generations behind. The parent stays unfinished until Decide.
        if h.unfinished {
            self.journal.replace(&head(pool), &h.head)?;
        }
        self.journal.append_with(
            &log(pool),
            &Event::Begin(Box::new(intent.clone())),
            Some((&format!("intents/{}", revision.txid), &intent)),
            None,
            || Ok(()),
        )?;
        super::boundary("intent", revision.generation);
        for (disk, index) in &targets {
            if let Err(e) = disk.prepare(*index, &revision, &bytes) {
                self.journal
                    .append(&log(pool), &Event::Abort(revision.txid.clone()))?;
                self.journal.close_intent(&revision.txid)?;
                return Err(super::failing::note_refusal(pool, disk, e));
            }
        }
        super::failing::forget_refusal(pool);
        #[cfg(test)]
        require(self.stop != Some("prepare"), "simulated crash")?;
        super::boundary("prepared", revision.generation);
        self.journal.append_with(
            &log(pool),
            &Event::Decide(revision.txid.clone()),
            Some((&head(pool), &Some(&intent.decision))),
            None,
            || {
                #[cfg(test)]
                require(self.stop != Some("decide"), "simulated crash")?;
                super::failpoint("commit-after-decide")?;
                super::boundary("decided", revision.generation);
                Ok(())
            },
        )?;
        #[cfg(test)]
        require(self.stop != Some("head"), "simulated crash")?;
        super::boundary("head", revision.generation);
        for (disk, index) in targets {
            disk.finish(index, &revision)?;
            #[cfg(test)]
            require(self.stop != Some("finish"), "simulated crash")?;
            super::boundary("finished", revision.generation);
        }
        let now = crate::storage::now();
        let snap = CachedLayoutSnapshot {
            revision: revision.clone(),
            layout: layout.clone(),
            captured_at: now,
            has_pending_job: false,
        };
        let mut ledger = self.admission_ledger()?;
        ledger.record_pool_coverage(pool, &revision.txid, revision.generation, layout);
        let clean = Self::persistent_ledger(&ledger)?;
        self.journal.append_with(
            &log(pool),
            &Event::Done(revision.txid.clone()),
            Some((super::ledger::LEDGER_PATH, &clean)),
            Some(&snap),
            || Ok(()),
        )?;
        cache_ledger(&clean);
        invalidate_free_extents(pool);
        cache_layout_snapshot(pool, &revision, layout, now, false);
        self.journal.close_intent(&revision.txid)?;
        Ok(revision)
    }

    /// Decode optional intent-journal jobs (parity-create-job, device-change-job, pending_job).
    /// Fails closed (`Ok(true)`) on unreadable/corrupt job files; `None` (`null`) settles to `false`.
    pub(super) fn has_active_job(&self, pool: &str) -> Result<bool> {
        Ok(self.fast_mirror_replacement(pool)?.is_some() || self.has_other_job(pool)?)
    }

    pub(super) fn cache_detach_job(
        &self,
        pool: &str,
    ) -> Result<Option<super::ssd_tier::CacheDetachJob>> {
        let path = format!("pools/{pool}/cache-detach-job");
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(None)
        }
    }

    pub(super) fn fast_mirror_replacement(
        &self,
        pool: &str,
    ) -> Result<Option<super::ssd_tier::FastMirrorReplaceJob>> {
        let path = format!("pools/{pool}/fast-mirror-replace-job");
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(None)
        }
    }

    /// The other side of a mirror can be lost before its new side, which has
    /// all files, is recorded. Going on without that disk records it.
    fn with_new_mirror_side(&self, pool: &str, survivors: &mut Layout) -> Result<()> {
        let Some(job) = self.fast_mirror_replacement(pool)?.filter(|j| j.leads()) else {
            return Ok(());
        };
        let here = |g: &String| survivors.members.iter().any(|m| m.records_guid == *g);
        let other = if job.side == "ssd" { "hdd" } else { "ssd" };
        let mirror = survivors.fast_mirrors.iter().position(|f| {
            f.home_id == job.home_id
                && job.replacement_members.iter().all(here)
                && !f.side(other).iter().all(here)
        });
        if let Some(fm) = mirror.map(|i| &mut survivors.fast_mirrors[i]) {
            *fm = job.with_new_side(fm);
        }
        Ok(())
    }

    /// Whether a new side of a Fast mirror gets its copy now. An open
    /// replacement that doesn't move must not keep another disk out.
    pub(super) fn fast_mirror_fills(&self, pool: &str) -> Result<bool> {
        Ok(self.fast_mirror_replacement(pool)?.is_some_and(|job| {
            job.decided
                || job.leads()
                || super::ssd_tier::new_side_whole(pool, &job)
                || super::ssd_tier::fast_mirror_copies(pool, &job.home_id)
                || super::ssd_tier::fast_mirror_rebuilt(pool, &job.home_id)
        }))
    }

    /// Whether anything but the replacement of a Fast mirror side is open.
    pub(super) fn has_other_job(&self, pool: &str) -> Result<bool> {
        Ok(self.has_job_beside_cache_detach(pool)?
            || !matches!(self.cache_detach_job(pool), Ok(None)))
    }

    pub(super) fn has_job_beside_cache_detach(&self, pool: &str) -> Result<bool> {
        Ok(self.pending_job(pool)?.is_some() || self.has_auxiliary_job(pool)?)
    }

    pub(super) fn has_auxiliary_job(&self, pool: &str) -> Result<bool> {
        if !matches!(
            super::parity::reshape::pending_job(&self.journal, pool),
            Ok(None)
        ) {
            return Ok(true);
        }
        if super::parity::rebuild::pending(&self.journal, pool)?.is_some()
            && !matches!(
                self.verified_layout(pool)
                    .and_then(|l| super::parity::rebuild::current(&self.journal, pool, &l)),
                Ok(None)
            )
        {
            return Ok(true);
        }
        self.has_other_auxiliary_job(pool)
    }

    /// The retry watcher runs outside the storage lock. Even an unconfirmed
    /// rebuild rules out short retries, so leave the record disks to recovery.
    pub(super) fn has_recorded_job(&self, pool: &str) -> Result<bool> {
        Ok(self.fast_mirror_replacement(pool)?.is_some()
            || self.pending_job(pool)?.is_some()
            || !matches!(
                super::parity::reshape::pending_job(&self.journal, pool),
                Ok(None)
            )
            || super::parity::rebuild::pending(&self.journal, pool)?.is_some()
            || self.has_other_auxiliary_job(pool)?
            || !matches!(self.cache_detach_job(pool), Ok(None)))
    }

    fn has_other_auxiliary_job(&self, pool: &str) -> Result<bool> {
        let pc_path = format!("pools/{pool}/parity-create-job");
        if self.journal.exists(&pc_path)? {
            match self
                .journal
                .single::<Option<super::parity::ParityCreateJob>>(&pc_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        let dc_path = format!("pools/{pool}/device-change-job");
        if self.journal.exists(&dc_path)? {
            match self
                .journal
                .single::<Option<super::live_change::DeviceChangeJob>>(&dc_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        let uc_path = format!("pools/{pool}/unsafe-create-job");
        if self.journal.exists(&uc_path)? {
            match self
                .journal
                .single::<Option<super::live_change::UnsafeCreateJob>>(&uc_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        let pa_path = format!("pools/{pool}/parity-attach-job");
        if self.journal.exists(&pa_path)? {
            match self
                .journal
                .single::<Option<super::parity::ParityAttachJob>>(&pa_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        let fm_path = format!("pools/{pool}/fast-mirror-create-job");
        if self.journal.exists(&fm_path)? {
            match self
                .journal
                .single::<Option<super::ssd_tier::FastMirrorCreateJob>>(&fm_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        if super::cache_replace::pending(self, pool)?.is_some() {
            return Ok(true);
        }
        let ca_path = format!("pools/{pool}/cache-attach-job");
        if self.journal.exists(&ca_path)? {
            match self
                .journal
                .single::<Option<super::ssd_tier::CacheAttachJob>>(&ca_path)
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(_) => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Terminal decision only. No disk erasure is performed here.
    pub fn tombstone(&mut self, expected: &Revision, plan_digest: &str) -> Result<()> {
        require(
            self.pending_job(&expected.pool)?.is_none(),
            "pool has an active job",
        )?;
        self.tombstone_for_job(expected, plan_digest)
    }

    pub(super) fn tombstone_for_job(
        &mut self,
        expected: &Revision,
        plan_digest: &str,
    ) -> Result<()> {
        self.journal.admit()?;
        let mut h = self.history(&expected.pool)?;
        let event = || Event::Destroy {
            revision: expected.clone(),
            plan_digest: plan_digest.into(),
        };
        h.apply(event())?;
        self.journal.append(&log(&expected.pool), &event())?;
        // Evict the destroyed pool's cached preview snapshot immediately on tombstone.
        evict_cached_layout_snapshot(&expected.pool);
        super::parity::session::retire_pool(&expected.pool);
        super::boundary("tombstone", expected.generation);
        Ok(())
    }
}

pub(super) fn head(pool: &str) -> String {
    format!("pools/{pool}/head")
}
pub(super) fn log(pool: &str) -> String {
    format!("pools/{pool}/decisions.log")
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum AccountEvent {
    Disabled,
    Renamed,
    Deleted,
    Revoked,
}

#[derive(Serialize, Deserialize)]
struct Change {
    installation: String,
    epoch: u64,
    uid: String,
    action: Action,
}
#[derive(Serialize, Deserialize)]
enum Action {
    Issue {
        folder: String,
        name: String,
    },
    Revoke(AccountEvent),
    // Change.uid is the folder identity for this record. An empty set
    // permanently supersedes earlier grants, including on layout rollback.
    ReplaceFolder {
        users: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        editors: BTreeSet<String>,
    },
}

#[derive(Default)]
struct Grants {
    revisions: BTreeMap<String, u64>,
    deleted: std::collections::BTreeSet<String>,
    epoch: u64,
    issued: BTreeMap<(String, String), (u64, String, bool)>,
}

const ACCOUNTS: &str = "accounts/revocations";
impl Store {
    pub(crate) fn reset_inventory(&self) -> Result<Vec<String>> {
        self.grants()?;
        let mut names = Vec::new();
        for id in self.enrolled_pools()? {
            require(
                self.pending_job(&id)?.is_none(),
                "finish pending Smart Pool work before resetting",
            )?;
            if self.history(&id)?.destroyed {
                continue;
            }
            names.push(self.pool_name(&id)?);
        }
        Ok(names)
    }

    /// The name a pool was made with, which needs none of its disks.
    pub(super) fn pool_name(&self, id: &str) -> Result<String> {
        let plan: serde_json::Value = self.journal.single(&format!("pools/{id}/provision"))?;
        Ok(plan["request"]["name"].as_str().unwrap_or(id).to_owned())
    }

    // The intent ledger survives a root exchange. Replaying a partial pass
    // skips identities whose durable revocation already removed every grant.
    pub(crate) fn revoke_all_grants(&mut self) -> Result<()> {
        for pool in self.enrolled_pools()? {
            for id in self.journal.rewrites(&pool)? {
                self.journal
                    .consume(&super::backend::rewrite::path(&pool, &id))?;
            }
            self.journal
                .consume(&format!("pools/{pool}/access-rewrite"))?;
        }
        let users: BTreeSet<_> = self
            .grants()?
            .issued
            .into_keys()
            .map(|(uid, _)| uid)
            .collect();
        for uid in users {
            self.revoke(&uid, AccountEvent::Deleted)?;
        }
        Ok(())
    }

    fn grants(&self) -> Result<Grants> {
        let mut g = Grants::default();
        self.journal.scan(ACCOUNTS, |change: Change| {
            require(
                change.installation == self.installation
                    && valid_id(&change.uid)
                    && change.epoch == g.epoch + 1
                    && change.epoch <= MAX_EPOCH,
                "broken grant history",
            )?;
            g.epoch = change.epoch;
            match change.action {
                Action::Issue { folder, name } => {
                    g.revisions.insert(folder.clone(), change.epoch);
                    require(
                        !g.deleted.contains(&change.uid),
                        "grant issued to retired identity",
                    )?;
                    g.issued
                        .insert((change.uid, folder), (change.epoch, name, false));
                }
                Action::ReplaceFolder { users, editors } => {
                    g.revisions.insert(change.uid.clone(), change.epoch);
                    require(
                        editors.iter().all(|uid| users.contains_key(uid)),
                        "editor outside grant set",
                    )?;
                    g.issued.retain(|(_, folder), _| *folder != change.uid);
                    for (uid, name) in users {
                        require(
                            valid_id(&uid) && valid_name(&name) && !g.deleted.contains(&uid),
                            "invalid replacement principal",
                        )?;
                        let edit = editors.contains(&uid);
                        g.issued
                            .insert((uid, change.uid.clone()), (change.epoch, name, edit));
                    }
                }
                Action::Revoke(reason) => {
                    g.issued.retain(|(uid, _), _| *uid != change.uid);
                    if matches!(reason, AccountEvent::Deleted) {
                        g.deleted.insert(change.uid);
                    }
                }
            }
            Ok(())
        })?;
        Ok(g)
    }

    fn account_change(&mut self, uid: &str, action: Action) -> Result<u64> {
        require(valid_id(uid), "invalid account identity")?;
        let grants = self.grants()?;
        require(
            !matches!(action, Action::Issue { .. }) || !grants.deleted.contains(uid),
            "retired account identity",
        )?;
        let epoch = grants.epoch + 1;
        require(epoch <= MAX_EPOCH, "grant epoch exhausted")?;
        self.journal.append(
            ACCOUNTS,
            &Change {
                installation: self.installation.clone(),
                epoch,
                uid: uid.into(),
                action,
            },
        )?;
        Ok(epoch)
    }

    pub(super) fn check_owner_principal(&self, j: &super::jobs::Job) -> Result<()> {
        let Some(super::jobs::Step::Reassign { principal, .. }) = j.steps.last() else {
            return Err(invalid("missing owner transfer"));
        };
        require(
            !self.grants()?.deleted.contains(principal),
            "deleted destination identity",
        )
    }
    pub(super) fn deleted_accounts(&self) -> Result<BTreeSet<String>> {
        Ok(self.grants()?.deleted)
    }

    pub(super) fn replace_grants(
        &mut self,
        folder: &str,
        users: &BTreeMap<String, String>,
        editors: &BTreeSet<String>,
    ) -> Result<Vec<SmartGrant>> {
        self.journal.admit()?;
        self.write_grants(folder, users, editors)
    }

    pub(super) fn restored_grants(
        &self,
        earlier: &super::Folder,
    ) -> Result<Option<Vec<SmartGrant>>> {
        let grants = self.grants()?;
        let mut restored = Vec::new();
        for grant in &earlier.grants {
            if grants.deleted.contains(&grant.account_uid) {
                continue;
            }
            let key = (grant.account_uid.clone(), earlier.id.clone());
            let Some((epoch, name, edit)) = grants.issued.get(&key) else {
                return Ok(None);
            };
            if grant.installation_id != self.installation
                || grant.name_at_grant != *name
                || grant.edit != edit.then_some(true)
            {
                return Ok(None);
            }
            restored.push(SmartGrant {
                epoch: *epoch,
                ..grant.clone()
            });
        }
        let count = grants
            .issued
            .keys()
            .filter(|(_, folder)| folder == &earlier.id)
            .count();
        Ok((count == restored.len()).then_some(restored))
    }

    pub(super) fn write_grants(
        &mut self,
        folder: &str,
        users: &BTreeMap<String, String>,
        editors: &BTreeSet<String>,
    ) -> Result<Vec<SmartGrant>> {
        let current = self.grants()?;
        require(
            valid_id(folder)
                && editors.iter().all(|uid| users.contains_key(uid))
                && users.iter().all(|(uid, name)| {
                    valid_id(uid) && valid_name(name) && !current.deleted.contains(uid)
                }),
            "invalid replacement principal",
        )?;
        let epoch = self.account_change(
            folder,
            Action::ReplaceFolder {
                users: users.clone(),
                editors: editors.clone(),
            },
        )?;
        Ok(users
            .iter()
            .map(|(uid, name)| SmartGrant {
                account_uid: uid.clone(),
                installation_id: self.installation.clone(),
                name_at_grant: name.clone(),
                edit: editors.contains(uid).then_some(true),
                epoch,
            })
            .collect())
    }

    pub fn issue(&mut self, folder: &str, uid: &str, name: &str) -> Result<SmartGrant> {
        self.journal.admit()?;
        require(
            valid_id(folder) && valid_name(name),
            "invalid folder or account",
        )?;
        let epoch = self.account_change(
            uid,
            Action::Issue {
                folder: folder.into(),
                name: name.into(),
            },
        )?;
        Ok(SmartGrant {
            account_uid: uid.into(),
            installation_id: self.installation.clone(),
            name_at_grant: name.into(),
            edit: None,
            epoch,
        })
    }

    pub fn revoke(&mut self, uid: &str, reason: AccountEvent) -> Result<()> {
        self.account_change(uid, Action::Revoke(reason)).map(|_| ())
    }

    /// Supply the enabled account currently looked up in the account
    /// store. A missing or unreadable ledger must prevent publication.
    // One verified revocation scan per inventory, independent of how many
    // folders are present. A copy on a member can predate a revocation.
    pub(super) fn issued_filter(&self) -> Result<impl Fn(&str, &SmartGrant) -> bool + '_> {
        let grants = self.grants()?;
        Ok(move |folder: &str, grant: &SmartGrant| {
            grant.installation_id == self.installation
                && grants
                    .issued
                    .get(&(grant.account_uid.clone(), folder.into()))
                    .is_some_and(|(epoch, name, edit)| {
                        grant.edit == edit.then_some(true)
                            && *epoch == grant.epoch
                            && name == &grant.name_at_grant
                    })
        })
    }

    pub(super) fn access_revision(&self, folder: &str) -> Result<u64> {
        Ok(self
            .grants()?
            .revisions
            .get(folder)
            .copied()
            .unwrap_or_default())
    }

    pub(super) fn revoked_since(&self, epoch: u64) -> Result<BTreeSet<String>> {
        let mut revoked = self.deleted_accounts()?;
        self.journal.scan(ACCOUNTS, |change: Change| {
            if change.epoch > epoch && matches!(change.action, Action::Revoke(_)) {
                revoked.insert(change.uid);
            }
            Ok(())
        })?;
        Ok(revoked)
    }

    pub(super) fn grant_epoch(&self) -> Result<u64> {
        Ok(self.grants()?.epoch)
    }

    pub fn permits(
        &self,
        folder: &str,
        grant: &SmartGrant,
        enabled_account: Option<(&str, &str)>,
    ) -> Result<bool> {
        let Some((uid, name)) = enabled_account else {
            return Ok(false);
        };
        Ok(uid == grant.account_uid
            && name == grant.name_at_grant
            && self.issued_filter()?(folder, grant))
    }
}
