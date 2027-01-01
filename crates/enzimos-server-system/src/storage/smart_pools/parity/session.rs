use super::*;
use crate::storage::smart_pools::journal::{IntentMount, Journal};
use crate::storage::smart_pools::media;
use crate::storage::smart_pools::ssd_tier;
use crate::storage::smart_pools::{absence, failing};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, TryLockError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    fs_uuid: String,
    md_uuid: String,
    generation: u64,
    verified: Option<u64>,
    open: bool,
    events: Vec<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tier_events: BTreeMap<String, Vec<u64>>,
    clean: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused: Option<Pause>,
    /// Members the proof does without.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    without: BTreeSet<String>,
    /// The set was proven until it lost a member, and closed for writing then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    intact: bool,
    /// The last save was cut off, and only what the arrays marked can be out of
    /// step. md itself forgets this if a disk drops out before that is repaired.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    marked: bool,
    /// Nothing else happened since, so that repair is all the set needs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    brief: bool,
    /// The arrays have the protection that is meant for their disks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fits: bool,
}

/// A change of the protection of a set that was closed with a proof. It lasts
/// until the arrays are closed again with a new one.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    fs_uuid: String,
    md_uuid: String,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in super::super) enum Pause {
    UncleanStop,
    CheckInterrupted,
    Fault,
    /// A check is running now. Never stored.
    Checking,
}

impl Session {
    fn proves(&self, set: &ParitySet) -> bool {
        self.fs_uuid == set.fs_uuid
            && self.md_uuid == set.md_uuid
            && self.clean
            && self.without == set.absent()
            && self.events.len() == present(&set.members)
            && self.tier_events.len() == set.extra_tiers.len()
            && set.extra_tiers.iter().all(|t| {
                self.tier_events
                    .get(&t.md_uuid)
                    .is_some_and(|ev| ev.len() == present(&t.members))
            })
            && self.generation != 0
            && self.verified == Some(self.generation)
    }
}

#[derive(Default)]
struct State {
    behind: Vec<String>,
    set: Option<ParitySet>,
    generation: u64,
    admitted: Option<Session>,
    checking: bool,
    copying: Option<Copying>,
    events: Vec<u64>,
    tier_events: BTreeMap<String, Vec<u64>>,
    monitoring: bool,
    quiet: Option<Vec<super::super::quiet::Disk>>,
    /// Since when it is taken apart on purpose, until it is opened again.
    apart: Option<Instant>,
    retry_incident: bool,
    retry_withdrawal: bool,
    paused: Option<Pause>,
    running: bool,
    /// A check started since this service did.
    began: bool,
    faulted: Option<Instant>,
    intact: bool,
    marked: bool,
    brief: bool,
    share_wait_until: Option<Instant>,
    fits: bool,
    /// A connected member that md dropped while the set was open with a proof,
    /// and since when.
    dropped: Option<(String, Instant)>,
    /// When a proven set stopped saving while md still used every member. It
    /// can drop a failing one a moment later.
    whole: Option<Instant>,
    /// The pool gives up a connected member that this set can do without.
    leaving: bool,
}

type Homes = BTreeMap<(String, String), Arc<Mutex<State>>>;
/// Time to open a set again after it was taken apart.
const APART: Duration = Duration::from_secs(60);

static HOMES: LazyLock<Mutex<Homes>> = LazyLock::new(Default::default);

fn home(pool: &str, id: &str) -> Arc<Mutex<State>> {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((pool.into(), id.into()))
        .or_default()
        .clone()
}

/// The state of a set for someone who keeps the storage of all pools waiting.
/// Whoever closes a home has it, and may wait for a disk that doesn't answer.
fn in_time<'a>(
    j: &Journal,
    pool: &str,
    id: &str,
    h: &'a Mutex<State>,
) -> Result<MutexGuard<'a, State>> {
    let Some(patience) = j.set_patience() else {
        return h.lock().map_err(unavailable);
    };
    // Since when it was found taken, and when that was seen last.
    type Taken = BTreeMap<(String, String), (Instant, Instant)>;
    static TAKEN: Mutex<Taken> = Mutex::new(BTreeMap::new());
    let taken = || TAKEN.lock().unwrap_or_else(|e| e.into_inner());
    let key = (pool.to_owned(), id.to_owned());
    loop {
        match h.try_lock() {
            Err(TryLockError::WouldBlock) => {}
            got => {
                taken().remove(&key);
                return got.map_err(unavailable);
            }
        }
        let now = Instant::now();
        let mut all = taken();
        let (since, seen) = all.entry(key.clone()).or_insert((now, now));
        if seen.elapsed() > Duration::from_secs(30) {
            *since = now;
        }
        *seen = now;
        let gives_up = since.elapsed() >= patience;
        drop(all);
        if gives_up {
            return Err(slow());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn closing(id: &str) -> String {
    format!("close {id}")
}

/// Writes the last data of a home. A lost disk may never answer that. It then
/// fails with `slow` and goes on by itself, and `answers` fails meanwhile.
pub(in super::super) fn write_out(
    pool: &str,
    set: &ParitySet,
    patience: Duration,
    write: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    // A spare can stall a flush before it belongs to the saved set.
    if complete(&set.members) && !lost_member(pool, set) {
        return write();
    }
    media::in_time(&closing(&set.home_id), patience, write).unwrap_or_else(|| Err(slow()))
}

fn close_mount(pool: &str, set: &ParitySet) -> Result<()> {
    let (of, home) = (pool.to_owned(), set.clone());
    write_out(pool, set, media::AWAKE, move || {
        freeze_mount_readonly(&of, &home)
    })
}

/// Fails with `slow` while the state of a set of this pool can't be had, or
/// while one of them still writes its last data.
pub(in super::super) fn answers(j: &Journal, pool: &str) -> Result<()> {
    if j.set_patience().is_none() {
        return Ok(());
    }
    for ((p, id), h) in snapshot() {
        if p != pool {
            continue;
        }
        if let Err(e) = in_time(j, pool, &id, &h)
            && pending(&e)
        {
            return Err(e);
        }
        if media::unanswered(&closing(&id)) {
            return Err(slow());
        }
    }
    Ok(())
}

fn path(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-scrub-{id}")
}

fn seal(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-closed-{id}")
}

fn rejoined(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-rejoined-{id}")
}

fn stopped_path(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-rejoined-stopped-{id}")
}

fn lost_path(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-rejoined-lost-{id}")
}

fn gone_path(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-gone-{id}")
}

fn gone(j: &Journal, pool: &str, id: &str) -> Result<bool> {
    let key = gone_path(pool, id);
    Ok(j.exists(&key)? && j.single(&key)?)
}

/// The disks that an unproven set lost first, until everything was read.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lost {
    disks: BTreeSet<String>,
    /// Reading everything found that they miss something.
    refused: bool,
}

fn lost_first(j: &Journal, pool: &str, id: &str) -> Result<Lost> {
    let key = lost_path(pool, id);
    if j.exists(&key)? {
        j.single(&key)
    } else {
        Ok(Lost::default())
    }
}

/// The disks that this set has to go on without, as they were lost before the
/// others and miss something.
pub(in super::super) fn refused(j: &Journal, pool: &str, id: &str) -> Result<BTreeSet<String>> {
    let lost = lost_first(j, pool, id)?;
    Ok(if lost.refused {
        lost.disks
    } else {
        BTreeSet::new()
    })
}

/// The last save is not whole with all disks. Without the ones that were lost
/// first it may be.
fn cut_short(j: &Journal, pool: &str, id: &str) -> Result<()> {
    newest().insert((pool.into(), id.into()), Newest::CutOff);
    let mut lost = lost_first(j, pool, id)?;
    if lost.disks.is_empty() {
        return Err(invalid(HALFWAY));
    }
    lost.refused = true;
    j.replace(&lost_path(pool, id), &lost)?;
    Err(unavailable(
        "not checked, a disk that came back misses saves that the others have",
    ))
}

/// Asks for a check of everything before the parity of this set counts again.
/// `lost` names the disks that were gone before the others.
pub(super) fn note_rejoined(
    j: &Journal,
    pool: &str,
    id: &str,
    lost: BTreeSet<String>,
) -> Result<()> {
    if !lost.is_empty() || j.exists(&lost_path(pool, id))? {
        let lost = Lost {
            disks: lost,
            refused: false,
        };
        j.replace(&lost_path(pool, id), &lost)?;
    }
    j.replace(&rejoined(pool, id), &true)?;
    newest().insert((pool.into(), id.into()), Newest::Unread);
    home(pool, id).lock().map_err(unavailable)?.leave_unproven();
    Ok(())
}

/// Asks for a check of a set whose disks were all gone before one of them could
/// record it. Its headers agree, so only its record says that it failed.
pub(in super::super) fn check_after_loss(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let id = &set.home_id;
    if unproven(j, pool, id) || read(j, pool, id)?.paused != Some(Pause::Fault) {
        return Ok(());
    }
    note_rejoined(j, pool, id, BTreeSet::new())
}

/// Remembers that a set stopped only because too many of its disks were gone at
/// once, while one of them is still missing.
pub(in super::super) fn note_gone(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    if read(j, pool, &set.home_id)?.paused == Some(Pause::Fault) {
        j.replace(&gone_path(pool, &set.home_id), &true)?;
    }
    Ok(())
}

/// Asks for the check of such a set once all its disks are there. Any other
/// fault stays with the owner, as a check that starts by itself may write the
/// parity again.
pub(in super::super) fn check_when_whole(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    there: impl Fn(&str) -> bool,
) -> Result<()> {
    let id = &set.home_id;
    let whole = |m: &super::ParityMember| !m.absent.0 && there(&m.member_guid);
    if set.state != ParitySetState::Ready
        || !set.groups().all(|(_, group)| group.iter().all(whole))
        || !gone(j, pool, id)?
    {
        return Ok(());
    }
    check_after_loss(j, pool, set)?;
    if unproven(j, pool, id) {
        take_reports(j, pool, set)?;
    }
    j.replace(&gone_path(pool, id), &false)
}

/// Whether this set was brought together after it lost too many disks, and its
/// parity and files weren't found right since.
pub(in super::super) fn unproven(j: &Journal, pool: &str, id: &str) -> bool {
    let key = rejoined(pool, id);
    !matches!(j.exists(&key), Ok(false)) && !matches!(j.single(&key), Ok(false))
}

/// Whether the file system of an unproven set had stopped as well, which puts
/// its structure in doubt.
fn stopped(j: &Journal, pool: &str, id: &str) -> Result<bool> {
    let key = stopped_path(pool, id);
    Ok(j.exists(&key)? && j.single(&key)?)
}

/// Leaves the errors from before the loss to the check of an unproven set,
/// which reads everything before anything is written.
pub(in super::super) fn take_reports(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    use super::super::damage;
    if damage::file_system_errors(j, pool)?.contains(&set.fs_uuid) {
        j.replace(&stopped_path(pool, &set.home_id), &true)?;
    }
    damage::clear_reports(j, pool, &set.fs_uuid)
}

pub(in super::super) fn prove(j: &Journal, pool: &str, id: &str) -> Result<()> {
    if unproven(j, pool, id) {
        if stopped(j, pool, id)? {
            j.replace(&stopped_path(pool, id), &false)?;
        }
        j.replace(&rejoined(pool, id), &false)?;
        newest().remove(&(pool.into(), id.into()));
    }
    // Last, as it says why the set is unproven.
    if !lost_first(j, pool, id)?.disks.is_empty() {
        j.replace(&lost_path(pool, id), &Lost::default())?;
    }
    Ok(())
}

/// What is known of the last commit of an unproven set. Nothing may be written
/// to the set before all of it was read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Newest {
    Unread,
    /// Parts of it were lost with the disks.
    CutOff,
    Read,
}

static NEWEST: Mutex<BTreeMap<(String, String), Newest>> = Mutex::new(BTreeMap::new());

fn newest() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), Newest>> {
    NEWEST.lock().unwrap_or_else(|e| e.into_inner())
}

pub(in super::super) fn unread(pool: &str, id: &str) -> bool {
    let known = newest().get(&(pool.into(), id.into())).copied();
    known.is_some_and(|n| n != Newest::Read)
}

pub(in super::super) fn cut_off(pool: &str, id: &str) -> bool {
    newest().get(&(pool.into(), id.into())) == Some(&Newest::CutOff)
}

/// Reads the last commit of an unproven set, which is open for reading only.
pub(in super::super) fn read_newest(
    j: &Journal,
    pool: &str,
    layout: &super::super::Layout,
    set: &ParitySet,
) -> Result<()> {
    require(opened(pool, set)?, "not checked, this storage is offline")?;
    let dir = mount_path(pool, &set.home_id);
    // Trying again by itself would end the same way.
    let ask_owner = |e| {
        let h = home(pool, &set.home_id);
        h.lock().unwrap_or_else(|e| e.into_inner()).began = true;
        e
    };
    let whole = mounted(&dir, &set.fs_uuid, 5)?
        && if super::super::activation::option(&dir, "rescue=nologreplay")? {
            // Btrfs refuses to scrub it like this.
            rebuild::nothing_new(j, pool, layout, set, None).map_err(ask_owner)?
        } else {
            let status = super::super::linux::scrub_status(&dir, true)?;
            super::super::linux::clean_scrub(&status)
                || rebuild::nothing_new(j, pool, layout, set, Some(&status)).map_err(ask_owner)?
        };
    require(
        !super::super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    for md in span::all_tier_md_paths(pool, set) {
        require(
            reshape::sys(&md, "degraded")? == "0",
            "a disk went missing during the check",
        )?;
    }
    if !whole {
        return cut_short(j, pool, &set.home_id);
    }
    if stopped(j, pool, &set.home_id)? && !super::damaged::sound(&dir).map_err(ask_owner)? {
        if !lost_first(j, pool, &set.home_id)?.disks.is_empty() {
            return cut_short(j, pool, &set.home_id);
        }
        return Err(ask_owner(invalid("its file system is damaged")));
    }
    super::super::damage::clear_reports(j, pool, &set.fs_uuid)?;
    newest().insert((pool.into(), set.home_id.clone()), Newest::Read);
    Ok(())
}

const HALFWAY: &str = "the last save stopped halfway when too many disks were gone at once. The disks stay as they are until an update can open it";

/// Btrfs finishes flushed saves when it opens a set for writing, and refuses
/// to open it if a part of them was lost. Tries that on a copy of a closed set.
pub(in super::super) fn try_log(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    devices: &[String],
) -> Result<()> {
    use super::super::overlay::try_out;
    // Twice, as making the copy can fail for reasons of its own.
    let opens = || try_out(devices, &set.fs_uuid, "");
    let Err(e) = opens().or_else(|_| opens()) else {
        return Ok(());
    };
    try_out(devices, &set.fs_uuid, ",rescue=nologreplay")?;
    if unproven(j, pool, &set.home_id) {
        return cut_short(j, pool, &set.home_id);
    }
    Err(e)
}

/// Remembers that a check starts by itself, unless one did in the last day.
fn first_today(j: &Journal, pool: &str, id: &str, now: u64) -> Result<bool> {
    let path = format!("pools/{pool}/parity-recheck-{id}");
    if j.exists(&path)? {
        match j.single::<u64>(&path) {
            Ok(then) if now.abs_diff(then) < 24 * 60 * 60 => return Ok(false),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(pool, home = id, %e, "replacing unreadable daily check record");
                j.replace(&path, &now)?;
                return Ok(false);
            }
        }
    }
    j.replace(&path, &now)?;
    Ok(true)
}

fn switch(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-switch-{id}")
}

/// Whether a switch that began after this record isn't finished. Every later
/// record ends that, because the set was in use again.
fn switching(j: &Journal, pool: &str, set: &ParitySet, record: &Session) -> bool {
    let of = |s: Switch| (s.fs_uuid, s.md_uuid, s.generation);
    let same = (set.fs_uuid.clone(), set.md_uuid.clone(), record.generation);
    j.single::<Switch>(&switch(pool, &set.home_id))
        .is_ok_and(|s| of(s) == same)
}

/// Whether a save was cut off and its areas are not repaired yet.
pub(super) fn marked(j: &Journal, pool: &str, set: &ParitySet) -> bool {
    read(j, pool, &set.home_id).is_ok_and(|record| record.marked)
}

fn read(j: &Journal, pool: &str, id: &str) -> Result<Session> {
    j.single(&path(pool, id))
}

/// A set from another server. Whether that one closed it is not known here, so
/// it counts as an unclean stop.
pub(in super::super) fn adopt(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    j.consume(&switch(pool, &set.home_id))?;
    j.replace(
        &path(pool, &set.home_id),
        &Session {
            fs_uuid: set.fs_uuid.clone(),
            md_uuid: set.md_uuid.clone(),
            generation: 0,
            verified: None,
            open: true,
            events: Vec::new(),
            tier_events: BTreeMap::new(),
            clean: false,
            paused: Some(Pause::UncleanStop),
            without: BTreeSet::new(),
            intact: false,
            marked: false,
            brief: false,
            fits: false,
        },
    )
}

impl State {
    fn admitted(&self, j: &Journal, pool: &str, set: &ParitySet) -> bool {
        self.admitted.as_ref().is_some_and(|s| {
            s.open && s.proves(set) && read(j, pool, &set.home_id).is_ok_and(|record| record == *s)
        })
    }

    /// Whether this is the open set, and it would leave with a proof.
    fn can_leave(&self, j: &Journal, pool: &str, set: &ParitySet) -> bool {
        let same = self.set.as_ref().is_some_and(|s| s.fs_uuid == set.fs_uuid);
        same && self.monitoring && self.admitted(j, pool, set) && self.healthy(pool, set).is_ok()
    }

    /// Whether the set is closed in the middle of a switch. An incident would
    /// end that, and nothing is open that it could stop.
    fn halfway(&self, j: &Journal, pool: &str, set: &ParitySet) -> bool {
        self.set.is_none() && read(j, pool, &set.home_id).is_ok_and(|r| switching(j, pool, set, &r))
    }

    /// Only for a while, so that a set that doesn't come back is a fault.
    fn is_apart(&self) -> bool {
        self.apart.is_some_and(|since| since.elapsed() < APART)
    }

    // During an online check md increments counters per disk on every write, so counters prove nothing until it finishes.
    fn in_use(&self) -> bool {
        self.checking && self.admitted.is_some()
    }

    fn healthy(&self, pool: &str, set: &ParitySet) -> Result<()> {
        if self.in_use()
            && let Some(copy) = &self.copying
        {
            return recovering(pool, set, copy.member.as_ref(), copy.joining);
        }
        // md can start to resync before the check itself does.
        healthy(pool, set, false, self.checking || self.running)?;
        if self.in_use() {
            no_mismatches(pool, set)?;
        }
        Ok(())
    }

    fn count(&mut self, pool: &str, set: &ParitySet) -> Result<()> {
        let now = (events(pool, set)?, span::all_extra_tier_events(pool, set)?);
        (self.events, self.tier_events) = now;
        Ok(())
    }

    /// Reads the counters until they agree and stay the same. A set that is
    /// still being written to at `end` gives the reason and is no fault.
    fn recount(
        &mut self,
        pool: &str,
        set: &ParitySet,
        end: Instant,
        hold: &mut Option<std::sync::mpsc::Sender<()>>,
    ) -> Result<Option<Unsettled>> {
        self.healthy(pool, set)?;
        let arrays = span::all_tier_md_paths(pool, set);
        let first: Vec<_> = arrays.iter().map(|md| written(md)).collect();
        let nudge = Instant::now() + Duration::from_millis(500);
        let (mut nudged, mut held) = (false, false);
        let mut before = None;
        loop {
            let counted = read_settled_events(pool, set);
            if let Ok(now) = &counted
                && before.as_ref() == Some(now)
                && (hold.is_none() || Instant::now() < end)
            {
                (self.events, self.tier_events) = now.clone();
                return self.healthy(pool, set).map(|()| None);
            }
            if Instant::now() > end {
                return Ok(Some(match counted {
                    Err(e) if e.0 == "smart-record-invalid" => Unsettled::Differs(e),
                    Err(e) => Unsettled::Busy(e),
                    Ok(_) => Unsettled::Busy(unavailable("md is still counting")),
                }));
            }
            // A slow save can finish after the first look, so keep looking until saves are held once.
            if !held
                && Instant::now() > nudge
                && arrays
                    .iter()
                    .zip(first.iter())
                    .any(|(md, initial)| initial.is_some() && written(md) > *initial)
            {
                held = true;
                *hold = super::super::app_folders::hold(&mount_path(pool, &set.home_id), end);
                nudged = false;
            }
            if !nudged && Instant::now() > nudge {
                nudged = true;
                for md in &arrays {
                    if let Err(e) = expire_safe_mode(md) {
                        tracing::warn!(md, %e, "md could not be asked to settle");
                    }
                }
            }
            let wait = if counted.is_ok() { 500 } else { 50 };
            before = counted.ok();
            std::thread::sleep(Duration::from_millis(wait));
        }
    }

    fn register(&mut self, j: &Journal, pool: &str, set: &ParitySet) {
        self.set = Some(set.clone());
        if let Ok(s) = read(j, pool, &set.home_id) {
            self.generation = self.generation.max(s.generation);
            self.marked |= s.marked;
        }
    }

    fn write(
        &mut self,
        j: &Journal,
        pool: &str,
        set: &ParitySet,
        verified: bool,
        open: bool,
    ) -> Result<()> {
        self.admitted = None;
        self.marked &= !verified;
        self.brief &= !verified;
        self.leaving &= !verified;
        self.whole = self.whole.filter(|_| !verified);
        self.dropped = self.dropped.take().filter(|_| !verified);
        let record = Session {
            fs_uuid: set.fs_uuid.clone(),
            md_uuid: set.md_uuid.clone(),
            generation: self.generation,
            verified: verified.then_some(self.generation),
            open,
            events: self.events.clone(),
            tier_events: self.tier_events.clone(),
            clean: verified,
            paused: self.paused.filter(|_| !verified),
            without: set.absent(),
            intact: self.intact && !verified,
            marked: self.marked,
            brief: self.brief,
            fits: self.fits,
        };
        j.replace(&path(pool, &set.home_id), &record)?;
        if open && (verified || self.brief) {
            // Without it the next start only checks more.
            let _ = std::fs::write(this_boot(pool, &set.home_id), []);
        }
        if verified && gone(j, pool, &set.home_id)? {
            j.replace(&gone_path(pool, &set.home_id), &false)?;
        }
        if verified && !open {
            j.replace(&seal(pool, &set.home_id), &record)?;
        }
        if verified && open {
            self.monitoring = true;
            self.admitted = Some(record);
        }
        Ok(())
    }

    fn invalidate(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
        if self.admitted.is_some() {
            self.paused = Some(Pause::Fault);
            self.faulted = Some(Instant::now());
            // A check may have found wrong parity before the disk went away.
            self.intact = (lost_member(pool, set) || self.leaving)
                && (!self.checking || no_mismatches(pool, set).is_ok());
        }
        self.brief = self.brief && !lost_member(pool, set);
        self.admitted = None;
        if self.copying.take().is_some() {
            self.checking = false;
        }
        self.monitoring = false;
        self.apart = None;
        let first = self.set.is_none();
        self.register(j, pool, set);
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("parity generation exhausted"))?;
        if first {
            j.consume(&seal(pool, &set.home_id))?;
        }
        self.write(j, pool, set, false, true)
    }

    /// A health check that was cut off by the stop of the service is no fault.
    /// The next start checks everything on its own.
    fn excuse(&mut self, j: &Journal, pool: &str, by_stop: fn(Instant) -> bool) -> Result<()> {
        if self.paused == Some(Pause::Fault)
            && self.faulted.is_some_and(by_stop)
            && let Some(set) = self.set.clone()
        {
            self.paused = Some(Pause::UncleanStop);
            self.write(j, pool, &set, false, true)?;
        }
        Ok(())
    }

    fn short_recovery(&self, now: Instant) -> bool {
        self.brief
            && (self.interrupted() || self.running)
            && self.share_wait_until.is_none_or(|end| now < end)
    }

    fn defer_share(&mut self, now: Instant) -> bool {
        if !self.short_recovery(now) {
            return false;
        }
        self.share_wait_until
            .get_or_insert(now + Duration::from_secs(40));
        true
    }

    fn interrupted(&self) -> bool {
        !self.began
            && self.admitted.is_none()
            && self.dropped.is_none()
            && match self.paused {
                Some(Pause::UncleanStop | Pause::CheckInterrupted) => true,
                Some(Pause::Fault) => self.intact,
                _ => false,
            }
    }

    fn may_end(&self) -> bool {
        self.monitoring && !self.running && !self.is_apart()
    }

    fn incident(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
        self.stop_saving(j, pool, set, false)
    }

    /// Whether the set is still closed, so that its record says how it was left.
    fn waits(&self, pool: &str, set: &ParitySet) -> bool {
        self.set.is_none() && !self.running && checksums::waits(pool, Some(&set.home_id))
    }

    /// `fault` if something is known to be wrong.
    fn stop_saving(&mut self, j: &Journal, pool: &str, set: &ParitySet, fault: bool) -> Result<()> {
        if self.waits(pool, set) {
            return Ok(());
        }
        super::super::writers::cohort::fence_home(pool, &set.fs_uuid);
        let root = mount_path(pool, &set.home_id);
        if let Err(e) = super::super::damage::note_stopped(j, pool, &root, &set.fs_uuid) {
            tracing::error!(pool, %e, "file system error not recorded");
        }
        if self.admitted.is_some() {
            let proven = self.admitted(j, pool, set);
            self.dropped = dropped(pool, set)
                .filter(|_| proven)
                .map(|m| (m, Instant::now()));
            let whole = proven && !fault && !self.checking && whole(pool, set);
            self.whole = whole.then(Instant::now);
            let why = if fault {
                Some("reported as a fault".into())
            } else {
                self.beyond_the_cache(j, pool, set)
            };
            match why {
                None => self.leave_unproven(),
                Some(_) if !fault && !self.leaving && self.may_check_again(j, pool, set) => {
                    self.check_again();
                    tracing::warn!(pool, home = %set.home_id, "saving stopped for a full check");
                }
                Some(why) => {
                    tracing::warn!(pool, home = %set.home_id, why, "saving ends with a fault")
                }
            }
        }
        let saved = self.invalidate(j, pool, set);
        self.withdraw(pool, set, saved)
    }

    // Returns a reason if the stop was caused by anything beyond a lost cache SSD (unanswered checks count as faults).
    fn beyond_the_cache(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Option<String> {
        let checked: Result<()> = (|| {
            require(self.admitted(j, pool, set), "no proof")?;
            require(
                super::super::absence::only_cache_lost(j, pool, &set.home_id)?,
                "no lost cache SSD that nothing depends on",
            )?;
            self.sound(j, pool, set)
        })();
        checked.err().map(|e| e.1)
    }

    fn sound(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
        require(!lost_member(pool, set), "a disk of the set is gone")?;
        self.healthy(pool, set)?;
        if !self.in_use() {
            match self.undisturbed(pool, set, LIVE_TIMEOUT) {
                Err(e) if pending(&e) => (),
                same => require(same?, "parity events changed")?,
            }
        }
        require(
            !super::super::damage::recorded(j, pool)?.contains(&set.fs_uuid),
            "errors on record",
        )?;
        let root = mount_path(pool, &set.home_id);
        if mounted(&root, &set.fs_uuid, 5)? {
            let root = std::fs::File::open(&root).map_err(unavailable)?;
            require(
                !super::super::writers::recent::new_errors(&root)?,
                "the file system reported errors",
            )?;
        }
        Ok(())
    }

    // Allows at most one automatic daily recheck when saving ended only due to pool-record verification failure.
    fn may_check_again(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> bool {
        let checked: Result<()> = (|| {
            require(!self.running && !self.checking, "a check is running")?;
            require(self.admitted(j, pool, set), "no proof")?;
            self.sound(j, pool, set)?;
            super::check_protection(pool, set, || Ok(false))?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let now = now.map_err(invalid)?.as_secs();
            require(first_today(j, pool, &set.home_id, now)?, "checked today")
        })();
        if let Err(e) = &checked {
            tracing::warn!(pool, home = %set.home_id, %e, "no check starts by itself");
        }
        checked.is_ok()
    }

    /// md dropped a member right after saving stopped. The set runs since then,
    /// so the others have all that this one has.
    fn dropped_late(&mut self, j: &Journal, pool: &str) -> Result<()> {
        let Some(set) = self.set.clone() else {
            return Ok(());
        };
        self.whole = self
            .whole
            .filter(|since| since.elapsed() < Duration::from_secs(60));
        if self.whole.is_none() || self.running || self.checking {
            return Ok(());
        }
        if faulty(pool, &set).is_none_or(|found| found.is_empty()) {
            return Ok(());
        }
        self.whole = None;
        let Some(member) = dropped(pool, &set) else {
            return Err(invalid("another disk is affected as well"));
        };
        no_mismatches(pool, &set)?;
        require(
            !super::super::damage::recorded(j, pool)?.contains(&set.fs_uuid),
            "errors on record",
        )?;
        self.dropped = Some((member, Instant::now()));
        self.intact = true;
        self.write(j, pool, &set, false, true)
    }

    /// The set waits for a full check, without a proof that it is intact.
    fn check_again(&mut self) {
        self.admitted = None;
        self.intact = false;
        self.brief = false;
        self.began = false;
        self.whole = None;
        self.paused = Some(Pause::CheckInterrupted);
    }

    fn fail(&mut self) {
        self.paused = Some(Pause::Fault);
        self.faulted = Some(Instant::now());
        self.intact = false;
        self.whole = None;
    }

    /// Nothing is known to be wrong, so the check starts by itself.
    fn leave_unproven(&mut self) {
        self.admitted = None;
        self.paused = Some(Pause::UncleanStop);
        self.intact = false;
        self.whole = None;
        // An earlier check says nothing about this.
        self.began = false;
    }

    fn withdraw(&mut self, pool: &str, set: &ParitySet, saved: Result<()>) -> Result<()> {
        let exports = super::super::readiness::withdraw_home(pool, &set.fs_uuid);
        let result = exports
            .and(close_mount(pool, set))
            .map_err(super::super::ssd_tier::withdrawal_error);
        self.retry_incident = saved.is_err();
        self.retry_withdrawal = result.is_err();
        withdraw(saved, result)
    }

    /// Stop saving and write the last data. The md headers have to be clean
    /// again before their counters say anything.
    fn settle_down(&mut self, pool: &str, set: &ParitySet) -> Result<()> {
        super::super::readiness::withdraw_home(pool, &set.fs_uuid)?;
        freeze_mount_readonly(pool, set)?;
        super::super::ssd_tier::hold_write_back(pool, &set.home_id, true)?;
        if self.checking {
            stop_check(pool, set)?;
            self.count(pool, set)?;
            self.checking = false;
        }
        events(pool, set)
            .map(drop)
            .or_else(|e| if pending(&e) { Err(e) } else { Ok(()) })
    }

    fn close(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
        require(self.admitted(j, pool, set), "parity proof unavailable")?;
        healthy(pool, set, false, false)?;
        let known = self.events.clone();
        require(
            self.kept_count(pool, set)?,
            &format!("md events moved away from {known:?}"),
        )?;
        self.write(j, pool, set, true, false)?;
        self.set = None;
        Ok(())
    }

    /// The same as `undisturbed`, once md marked the arrays clean.
    fn kept_count(&mut self, pool: &str, set: &ParitySet) -> Result<bool> {
        events(pool, set)?;
        span::all_extra_tier_events(pool, set)?;
        self.undisturbed(pool, set, OPEN_TIMEOUT)
    }

    /// Whether nothing but saves happened to the set since it was last counted.
    /// Goes on from the counts it finds then. The record needs those only after
    /// a clean stop, which writes them.
    fn undisturbed(&mut self, pool: &str, set: &ParitySet, timeout: Duration) -> Result<bool> {
        // md can move on between the headers of two disks.
        for wait in [50, 50, 0] {
            let (base, tiers) = match read_events(pool, set, timeout) {
                Err(_) if wait != 0 => {
                    std::thread::sleep(Duration::from_millis(wait));
                    continue;
                }
                result => result?,
            };
            let same = only_saves(complete(&set.members), &self.events, &base)
                && tiers.len() == self.tier_events.len()
                && set.extra_tiers.iter().all(|tier| {
                    let known = self.tier_events.get(&tier.md_uuid);
                    let both = known.zip(tiers.get(&tier.md_uuid));
                    both.is_some_and(|(known, now)| only_saves(complete(&tier.members), known, now))
                });
            if same {
                let settled = |now: Running| now.iter().map(Seen::settled).collect();
                let tiers = tiers.into_iter().map(|(md, now)| (md, settled(now)));
                let now = (settled(base), tiers.collect());
                let before = (&self.events, &self.tier_events);
                if set.groups().all(|(_, members)| complete(members)) && before != (&now.0, &now.1)
                {
                    tracing::info!(pool, home = %set.home_id, ?before, ?now, "saves left the md counts higher");
                }
                (self.events, self.tier_events) = now;
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(wait));
        }
        Ok(false)
    }

    fn open(&mut self, j: &Journal, pool: &str, set: &ParitySet) -> Result<bool> {
        if self.set.is_some() {
            return Ok(self.admitted(j, pool, set));
        }
        // During daemon absence md is authoritative. A matching one-use seal
        // and clean, fully protected headers with identical per-slot counters suffice
        // at startup. They do not prove uninterrupted observation.
        // Consume a separate one-use seal before observing the array. Even a failed
        // open replacement then leaves the previous closed proof unusable.
        let key = seal(pool, &set.home_id);
        let closed = j.single::<Session>(&key).ok();
        let consumed = j.consume(&key)?;
        self.set = Some(set.clone());
        (self.whole, self.dropped) = (None, None);
        let Ok(record) = read(j, pool, &set.home_id) else {
            return Ok(false);
        };
        self.generation = record.generation;
        self.fits = record.fits;
        let unproven = unproven(j, pool, &set.home_id);
        let whole = complete(&set.members) && !unproven;
        let whole = whole && set.extra_tiers.iter().all(|t| complete(&t.members));
        let cut = record.open && record.proves(set) && whole;
        self.marked = cut || record.marked;
        self.brief = cut || (record.brief && whole);
        self.share_wait_until = None;
        self.intact = record.intact && !self.marked && !unproven;
        // A set closed while it grew has no proof for its new tier.
        let grown = record.tier_events.len() != set.extra_tiers.len();
        self.paused = if unproven || (record.verified.is_some() && (record.open || grown)) {
            Some(Pause::UncleanStop)
        } else {
            record.paused
        };
        if !unproven
            && consumed
            && closed.as_ref() == Some(&record)
            && !record.open
            && record.proves(set)
        {
            self.events.clone_from(&record.events);
            self.tier_events.clone_from(&record.tier_events);
            self.write(j, pool, set, true, true)?;
            return Ok(true);
        }
        Ok(false)
    }
}

pub(super) fn lost_member(pool: &str, set: &ParitySet) -> bool {
    set.groups().any(|(tier, members)| {
        let gone = members.iter().filter(|m| !m.absent.0).any(|m| {
            crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", m.member_guid))
        });
        let degraded = std::fs::canonicalize(span::tier_md_path(pool, &set.home_id, tier))
            .ok()
            .and_then(|dev| {
                let sys = Path::new("/sys/block")
                    .join(dev.file_name()?)
                    .join("md/degraded");
                std::fs::read_to_string(sys)
                    .ok()?
                    .trim()
                    .parse::<usize>()
                    .ok()
            });
        gone || degraded.is_some_and(|n| n > members.len() - present(members))
    })
}

/// The connected members that md gave up after an error, or None if md can't
/// be asked.
fn faulty(pool: &str, set: &ParitySet) -> Option<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for (tier, members) in set.groups() {
        let name = |path: String| Some(std::fs::canonicalize(path).ok()?.file_name()?.to_owned());
        let md = Path::new("/sys/block")
            .join(name(span::tier_md_path(pool, &set.home_id, tier))?)
            .join("md");
        for m in members.iter().filter(|m| !m.absent.0) {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            let dev = name(format!("/dev/mapper/{dm}"))?;
            let state = std::fs::read_to_string(md.join(format!("dev-{}/state", dev.display())));
            if state.ok()?.trim().split(',').any(|flag| flag == "faulty")
                && !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", m.member_guid))
            {
                found.insert(m.member_guid.clone());
            }
        }
    }
    Some(found)
}

/// Whether an array of this set runs without this connected member. None while
/// md can't be asked.
fn runs_without(pool: &str, set: &ParitySet, member: &str) -> Option<bool> {
    let name = |path: String| Some(std::fs::canonicalize(path).ok()?.file_name()?.to_owned());
    let mut without = false;
    for (tier, members) in set.groups() {
        if !members.iter().any(|m| m.member_guid == member) {
            continue;
        }
        let md = Path::new("/sys/block")
            .join(name(span::tier_md_path(pool, &set.home_id, tier))?)
            .join("md");
        std::fs::read_to_string(md.join("degraded")).ok()?;
        let dm = span::tier_dm_name(pool, member, &set.home_id, tier);
        let state = name(format!("/dev/mapper/{dm}")).and_then(|dev| {
            std::fs::read_to_string(md.join(format!("dev-{}/state", dev.display()))).ok()
        });
        let failed = |s: String| s.trim().split(',').any(|flag| flag == "faulty");
        // One that is back has a new device, and md still has the old one.
        without |= state.is_none_or(failed);
    }
    Some(without)
}

/// md reads from a disk without end when it goes away after the set lost all it
/// can do without. A program that waits for such a read holds on to every set it
/// has open. Marking the disk as failed ends the read.
pub(in super::super) fn end_reads(
    pool: &str,
    set: &ParitySet,
    lost: impl Fn(&str) -> bool,
) -> bool {
    let name = |path: String| Some(std::fs::canonicalize(path).ok()?.file_name()?.to_owned());
    let mut ended = false;
    for (tier, members) in set.groups() {
        let Some(md) = name(span::tier_md_path(pool, &set.home_id, tier)) else {
            continue;
        };
        let md = Path::new("/sys/block").join(md).join("md");
        let degraded = std::fs::read_to_string(md.join("degraded")).unwrap_or_default();
        // As long as md can do without one more, the disk that went away may
        // have missed nothing.
        if degraded.trim().parse().unwrap_or(0) < 1 + usize::from(tier == 0 && set.dual()) {
            continue;
        }
        for m in members.iter().filter(|m| lost(&m.member_guid)) {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            let Some(dev) = name(format!("/dev/mapper/{dm}")) else {
                continue;
            };
            let state = md.join(format!("dev-{}/state", dev.display()));
            if std::fs::read_to_string(&state).is_ok_and(|s| !s.contains("faulty"))
                && !still_on_it(pool, set, &m.member_guid)
            {
                // md refuses this for a disk it needs, but marks it all the same.
                let _ = std::fs::write(&state, "faulty");
                ended = true;
            }
        }
    }
    ended
}

/// Connected members that an array of this set doesn't use any more, and whether
/// they stopped working.
pub(in super::super) fn unused_members(pool: &str, set: &ParitySet) -> BTreeMap<String, bool> {
    let failed = faulty(pool, set).unwrap_or_default();
    let all = set.groups().flat_map(|(_, m)| m).map(|m| &m.member_guid);
    all.filter(|m| {
        !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{m}"))
            && runs_without(pool, set, m) == Some(true)
    })
    .map(|m| {
        let stopped = failed.contains(m) && still_on_it(pool, set, m);
        (m.clone(), stopped)
    })
    .collect()
}

/// Whether no block of the members, besides `except`, failed its checksum since
/// the last successful check.
pub(super) fn clean(pool: &str, set: &ParitySet, except: &str) -> bool {
    set.groups().all(|(tier, members)| {
        let mut others = members
            .iter()
            .filter(|m| !m.absent.0 && m.member_guid != except);
        others.all(|m| {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            verify_checksums(None, &dm).is_ok()
        })
    })
}

/// The only member that md dropped, while it uses all others.
fn dropped(pool: &str, set: &ParitySet) -> Option<String> {
    let mut found = faulty(pool, set)?;
    let member = found.pop_first()?;
    let others = others_in_sync(pool, set, &member) && clean(pool, set, &member);
    (found.is_empty() && others && still_on_it(pool, set, &member)).then_some(member)
}

/// Whether md's member is still on the disk that is connected now. One that was
/// unplugged and is back is a new device, and only missed some saves.
fn still_on_it(pool: &str, set: &ParitySet, member: &str) -> bool {
    set.groups().all(|(tier, members)| {
        let dm = span::tier_dm_name(pool, member, &set.home_id, tier);
        !members.iter().any(|m| m.member_guid == member)
            || ssd_tier::still_on(&format!("/dev/mapper/{dm}"), member)
    })
}

fn whole(pool: &str, set: &ParitySet) -> bool {
    faulty(pool, set).is_some_and(|found| found.is_empty())
        && others_in_sync(pool, set, "")
        && clean(pool, set, "")
        && no_mismatches(pool, set).is_ok()
}

pub(in super::super) fn runs(pool: &str, set: &ParitySet) -> bool {
    Path::new(&span::tier_md_path(pool, &set.home_id, 0)).exists()
}

/// Whether this set is closed for saving but still runs without a connected
/// member, and nothing shows that the pool can give that one up. Opened again,
/// its headers tell which disk stopped first.
pub(in super::super) fn stuck(pool: &str, set: &ParitySet) -> bool {
    home(pool, &set.home_id).lock().is_ok_and(|s| {
        s.admitted.is_none()
            && !s.running
            && !s.checking
            && s.whole.is_none()
            && !(s.intact && s.dropped.is_some())
            && (faulty(pool, set).is_some_and(|found| !found.is_empty()) || left_out(pool, set))
    })
}

/// Whether the array was put together without a member that is connected again.
fn left_out(pool: &str, set: &ParitySet) -> bool {
    set.groups().any(|(tier, members)| {
        let name = |path: String| Some(std::fs::canonicalize(path).ok()?.file_name()?.to_owned());
        let Some(md) = name(span::tier_md_path(pool, &set.home_id, tier)) else {
            return false;
        };
        let md = Path::new("/sys/block").join(md).join("md");
        members.iter().filter(|m| !m.absent.0).any(|m| {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            let used = name(format!("/dev/mapper/{dm}"))
                .is_some_and(|dev| md.join(format!("dev-{}", dev.display())).exists());
            !used
                && !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", m.member_guid))
        })
    })
}

/// Forget that a closed set can do without a member.
pub(in super::super) fn doubt(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    (s.intact, s.dropped, s.whole) = (false, None, None);
    let mut record = read(j, pool, &set.home_id)?;
    if !record.intact {
        return Ok(());
    }
    record.intact = false;
    record.paused = Some(Pause::UncleanStop);
    j.replace(&path(pool, &set.home_id), &record)
}

impl Session {
    /// Whether the parity of this set is known to be right although a member
    /// is gone, so that nothing needs that member.
    fn goes_on(&self, j: &Journal, pool: &str, set: &ParitySet) -> bool {
        self.fs_uuid == set.fs_uuid
            && self.md_uuid == set.md_uuid
            && !super::rebuild::is_dirty(pool, &set.home_id)
            && !unproven(j, pool, &set.home_id)
            && (self.intact || self.sealed(j, pool, &set.home_id) || switching(j, pool, set, self))
    }

    fn sealed(&self, j: &Journal, pool: &str, id: &str) -> bool {
        !self.open
            && self.clean
            && self.generation != 0
            && self.verified == Some(self.generation)
            && j.single::<Session>(&seal(pool, id))
                .is_ok_and(|closed| closed == *self)
    }
}

/// Whether the pool can give up a missing member of this set. A set that was
/// cut off in a write may need every member to be complete again.
pub(in super::super) fn goes_on(j: &Journal, pool: &str, set: &ParitySet) -> bool {
    read(j, pool, &set.home_id).is_ok_and(|record| record.goes_on(j, pool, set))
}

/// The same for a member that is still there. Nothing checks the set right now
/// and md uses all of its other members.
pub(in super::super) fn would_go_on(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    member: &str,
) -> bool {
    let h = home(pool, &set.home_id);
    // Whoever has it may be waiting for the disk in question.
    h.try_lock().is_ok_and(|s| {
        !s.checking
            && !s.running
            && (s.monitoring && s.admitted(j, pool, set) || goes_on(j, pool, set))
            && others_in_sync(pool, set, member)
    })
}

/// Whether nobody has the state of this set. Whoever has it may be waiting for
/// a disk.
pub(in super::super) fn free(pool: &str, id: &str) -> bool {
    home(pool, id).try_lock().is_ok()
}

pub(super) fn others_in_sync(pool: &str, set: &ParitySet, member: &str) -> bool {
    survivors_in_sync(pool, set, member, None)
}

pub(super) fn survivors_in_sync(
    pool: &str,
    set: &ParitySet,
    member: &str,
    withdrawing: Option<u32>,
) -> bool {
    set.groups().all(|(tier, members)| {
        // A short repair starts one tier at a time. Only withdrawal can
        // tolerate another tier being offline, never an unknown state.
        let path = span::tier_md_path(pool, &set.home_id, tier);
        if withdrawing.is_some_and(|active| active != tier)
            && std::fs::symlink_metadata(&path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return true;
        }
        let name = |path: String| Some(std::fs::canonicalize(path).ok()?.file_name()?.to_owned());
        let Some(md) = name(path) else {
            return false;
        };
        let md = Path::new("/sys/block").join(md).join("md");
        let mut others = members
            .iter()
            .filter(|m| !m.absent.0 && m.member_guid != member);
        others.all(|m| {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            name(format!("/dev/mapper/{dm}")).is_some_and(|dev| {
                let state = md.join(format!("dev-{}/state", dev.display()));
                std::fs::read_to_string(state)
                    .is_ok_and(|s| s.trim().split(',').any(|flag| flag == "in_sync"))
            })
        })
    })
}

#[cfg(test)]
pub(in super::super) fn record_loss(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    intact: bool,
) -> Result<()> {
    let record = Session {
        fs_uuid: set.fs_uuid.clone(),
        md_uuid: set.md_uuid.clone(),
        generation: 2,
        verified: None,
        open: true,
        events: vec![],
        tier_events: BTreeMap::new(),
        clean: false,
        paused: None,
        without: BTreeSet::new(),
        intact,
        marked: false,
        brief: false,
        fits: false,
    };
    j.replace(&path(pool, &set.home_id), &record)
}

impl State {
    // Switches protection offline and carries proof across the unprotected window via a durable switch record.
    fn fit(
        &mut self,
        j: &Journal,
        pool: &str,
        set: &ParitySet,
        members: &[Member],
        record: &Session,
    ) -> Result<()> {
        let key = switch(pool, &set.home_id);
        if !switching(j, pool, set, record) {
            let found = examine_closed(pool, set, members)?;
            if record.sealed(j, pool, &set.home_id) {
                let recorded = std::iter::once(Some(&record.events)).chain(
                    set.extra_tiers
                        .iter()
                        .map(|t| record.tier_events.get(&t.md_uuid)),
                );
                for (((_, group), now), before) in set.groups().zip(&found).zip(recorded) {
                    let kept = group
                        .iter()
                        .filter(|m| !record.without.contains(&m.member_guid))
                        .zip(before.into_iter().flatten())
                        .filter(|(m, _)| !m.absent.0)
                        .map(|(_, n)| *n);
                    require(
                        kept.eq(now.iter().copied()),
                        "parity set changed while it was closed",
                    )?;
                }
            }
            let begun = Switch {
                fs_uuid: set.fs_uuid.clone(),
                md_uuid: set.md_uuid.clone(),
                generation: record.generation,
            };
            j.replace(&key, &begun)?;
        }
        super::super::pause("parity-switch-recorded");
        j.consume(&seal(pool, &set.home_id))?;
        for (tier, group) in set.groups() {
            let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
            for m in there(group) {
                open_closed(pool, set, members, extra, m)?;
            }
        }
        for group in protection::groups(j, pool, members, set) {
            let headers = group.headers()?;
            // Nothing was saved since the proof, so nothing can be unfinished.
            require(
                headers.iter().all(|m| !m.state_dirty)
                    && current(headers.iter()).is_some_and(|slots| slots.len() == headers.len()),
                "parity set changed while its protection was switched",
            )?;
            // The list of unreadable blocks can't be taken away. It keeps the log.
            if !group.fits(&headers) && !headers.iter().any(|m| m.bad) {
                group.switch()?;
                super::super::pause("parity-switched-group");
            }
            group.stop()?;
        }
        close_members(pool, set)?;
        let mut counts = examine_closed(pool, set, members)?.into_iter();
        self.events = counts.next().unwrap_or_default();
        self.tier_events = (set.extra_tiers.iter().map(|t| t.md_uuid.clone()))
            .zip(counts)
            .collect();
        self.generation = record
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("parity generation exhausted"))?;
        self.paused = None;
        self.intact = false;
        self.marked = false;
        self.fits = true;
        self.write(j, pool, set, true, false)?;
        super::super::pause("parity-switch-closed");
        j.consume(&key)?;
        Ok(())
    }
}

fn withdraw(saved: Result<()>, withdrawal: Result<()>) -> Result<()> {
    match (saved, withdrawal) {
        (Err(a), Err(b)) => Err(super::super::ssd_tier::withdrawal_error(format!(
            "parity incident persistence failed ({a}), withdrawal failed ({b})"
        ))),
        (a, b) => b.and(a),
    }
}

pub(in super::super) fn unresolved(j: &Journal, pool: &str, id: &str) -> bool {
    let h = home(pool, id);
    let Ok(mut s) = h.lock() else { return true };
    let Some(set) = s.set.clone() else {
        return true;
    };
    if s.admitted(j, pool, &set) {
        return false;
    }
    if s.admitted.is_some()
        && let Err(e) = s.incident(j, pool, &set)
    {
        tracing::error!(%e,"failed to withdraw unreadable parity proof");
    }
    true
}

pub(in super::super) fn fence(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    if s.halfway(j, pool, set) || s.waits(pool, set) {
        return Ok(());
    }
    s.running = false;
    s.intact = false;
    if s.admitted.take().is_some() {
        tracing::warn!(pool, home = %set.home_id, "parity saving stopped for a change or a repair");
    }
    s.incident(j, pool, set)
}

/// Closes the set for a check that is about to start. If it never does, the
/// server starts it later.
pub(in super::super) fn fence_for_check(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    if let Ok(mut s) = home(pool, &set.home_id).lock() {
        s.paused = Some(Pause::CheckInterrupted);
        s.began = false;
        s.checking = false;
    }
    fence(j, pool, set)
}

/// Closes a set whose disk got what it missed. Like after a power cut, nothing
/// but what md still marks has to be checked before somebody saves.
pub(super) fn caught_up(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(s.admitted.is_none() && !s.in_use(), INTERRUPTED)?;
    (s.marked, s.brief, s.intact) = (true, true, false);
    (s.began, s.dropped, s.whole) = (false, None, None);
    s.paused = Some(Pause::UncleanStop);
    s.write(j, pool, set, false, true)?;
    s.monitoring = false;
    s.set = None;
    Ok(())
}

pub(in super::super) fn paused(pool: &str, id: &str) -> Option<Pause> {
    let h = home(pool, id);
    let s = h.lock().ok()?;
    if s.running {
        Some(Pause::Checking)
    } else {
        s.paused
    }
}

pub(in super::super) fn defer_share(pool: &str, id: &str) -> bool {
    !cut_off(pool, id)
        && home(pool, id)
            .lock()
            .is_ok_and(|mut s| s.defer_share(Instant::now()))
}

pub(in super::super) fn short_recovery(pool: &str, id: &str) -> bool {
    !cut_off(pool, id)
        && home(pool, id)
            .lock()
            .is_ok_and(|s| s.short_recovery(Instant::now()))
}

pub(in super::super) fn changing(pool: &str, id: &str) -> bool {
    super::super::pool_held(pool) && !home(pool, id).lock().is_ok_and(|s| s.running)
}

fn attempt(pool: &str, id: &str) -> String {
    format!("pools/{pool}/parity-fault-check-{id}")
}

impl State {
    fn retry_fault(
        &mut self,
        j: &Journal,
        pool: &str,
        set: &ParitySet,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.paused != Some(Pause::Fault)
            || self.intact
            || self.admitted.is_some()
            || self.running
            || self.checking
            || self.dropped.is_some()
            || !self.behind.is_empty()
            || self.set.as_ref() != Some(set)
            || !set.groups().all(|(_, group)| complete(group))
            || j.exists(&attempt(pool, &set.home_id))?
        {
            return Ok(());
        }
        let record = read(j, pool, &set.home_id)?;
        if record.paused != Some(Pause::Fault)
            || record.generation != self.generation
            || record.fs_uuid != set.fs_uuid
            || record.md_uuid != set.md_uuid
            || record.intact
        {
            return Ok(());
        }
        check()?;
        // A cut must leave either the original fault or a full check to resume.
        // Only a new proof gives the next fault another automatic attempt.
        self.check_again();
        if let Err(e) = self
            .write(j, pool, set, false, true)
            .and_then(|()| j.replace(&attempt(pool, &set.home_id), &true))
        {
            self.fail();
            return Err(e);
        }
        tracing::info!(pool, home = %set.home_id, "checking the whole parity set after a fault");
        Ok(())
    }
}

pub(in super::super) fn check_return(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    cache: Option<&Cache>,
) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    s.retry_fault(j, pool, set, || {
        require(
            !unproven(j, pool, &set.home_id)
                && !cut_off(pool, &set.home_id)
                && absence::incident(j, pool)?.is_empty(),
            "disk return still pending",
        )?;
        check_source(pool, set, cache)?;
        // Old checksum errors are for the check to judge, not a reason to skip it.
        healthy(pool, set, false, true)?;
        for md in span::all_tier_md_paths(pool, set) {
            require(
                reshape::sys(&md, "sync_action")? == "idle"
                    && reshape::sys(&md, "resync_start")? == "none",
                "parity resync pending",
            )?;
        }
        read_settled_events(pool, set)?;
        require(
            set.groups()
                .flat_map(|(_, group)| group)
                .all(|m| still_on_it(pool, set, &m.member_guid)),
            "a disk changed",
        )
    })
}

pub(in super::super) fn failed_return(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    if s.paused == Some(Pause::CheckInterrupted)
        && s.admitted.is_none()
        && !s.running
        && s.set.as_ref() == Some(set)
        && j.exists(&attempt(pool, &set.home_id))?
    {
        s.fail();
        s.write(j, pool, set, false, true)?;
    }
    Ok(())
}

/// Whether a stop of the server or a disk that left and came back unchanged
/// keeps the home from saving. A check that already failed since then needs the
/// owner.
pub(in super::super) fn interrupted(pool: &str, id: &str) -> bool {
    let h = home(pool, id);
    h.lock()
        .is_ok_and(|s| s.interrupted() && !cut_off(pool, id))
}

/// Saving returns by itself once the check has passed.
pub(in super::super) fn awaits_check(pool: &str, id: &str) -> bool {
    interrupted(pool, id) || home(pool, id).lock().is_ok_and(|s| s.running)
}

/// Members that stopped before the rest of their set, by pool and home.
static BEHIND: Mutex<BTreeMap<(String, String), Vec<String>>> = Mutex::new(BTreeMap::new());

pub(super) fn note_behind(
    pool: &str,
    home: &str,
    members: &[super::ParityMember],
    slots: &[usize],
) {
    if let Ok(mut homes) = BEHIND.lock() {
        let behind = homes.entry((pool.to_owned(), home.to_owned())).or_default();
        for slot in slots {
            let member = &members[*slot].member_guid;
            if !behind.contains(member) {
                behind.push(member.clone());
            }
        }
    }
}

fn take_behind(pool: &str, home: &str) -> Vec<String> {
    BEHIND
        .lock()
        .ok()
        .and_then(|mut homes| homes.remove(&(pool.to_owned(), home.to_owned())))
        .unwrap_or_default()
}

static STOPPED_TOGETHER: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

pub(super) fn note_stopped_together(pool: &str, home: &str) {
    let mut sets = STOPPED_TOGETHER.lock().unwrap_or_else(|e| e.into_inner());
    sets.insert((pool.to_owned(), home.to_owned()));
}

pub(in super::super) fn take_stopped_together(pool: &str, home: &str) -> bool {
    let mut sets = STOPPED_TOGETHER.lock().unwrap_or_else(|e| e.into_inner());
    sets.remove(&(pool.to_owned(), home.to_owned()))
}

/// Members that kept the last try to open this home from working, because they
/// stopped before the others. The one that stopped first comes first.
pub(in super::super) fn left_behind(pool: &str, id: &str) -> Result<Vec<String>> {
    Ok(home(pool, id).lock().map_err(unavailable)?.behind.clone())
}

/// Takes a set apart that is opened again right after. Until then the missing
/// devices of a healthy one are no fault.
pub(in super::super) fn take_apart(
    pool: &str,
    set: &ParitySet,
    close: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    s.apart = (s.admitted.is_some() && s.healthy(pool, set).is_ok()).then(Instant::now);
    drop(s);
    let closed = close();
    if closed.is_err() {
        h.lock().map_err(unavailable)?.apart = None;
    }
    closed
}

/// Exists once the set was open in this boot with nothing in doubt but what its
/// arrays mark. Arrays that a start after a power cut assembled don't have it,
/// and by then can have lost some of the marks.
fn this_boot(pool: &str, id: &str) -> String {
    format!("/run/enzimos-server/parity-open-{pool}-{id}")
}

/// Whether only the service ended while the set was open, and its arrays went
/// on without it.
pub(in super::super) fn left_running(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
) -> bool {
    let there = |m: &ParityMember| members.iter().any(|d| d.records_guid == m.member_guid);
    home(pool, &set.home_id)
        .lock()
        .is_ok_and(|s| s.set.is_none())
        && set.state == ParitySetState::Ready
        && set
            .groups()
            .all(|(_, group)| complete(group) && group.iter().all(there))
        && !unproven(j, pool, &set.home_id)
        && read(j, pool, &set.home_id).is_ok_and(|r| r.brief || (r.open && r.proves(set)))
        && Path::new(&this_boot(pool, &set.home_id)).exists()
        && span::all_tier_md_paths(pool, set)
            .iter()
            .all(|md| Path::new(md).exists())
}

/// Stops such arrays the way the repair of the marked areas needs them. Any
/// doubt is an error, and leads to the full check.
pub(in super::super) fn stop_left_running(
    j: &Journal,
    pool: &str,
    layout: &super::super::Layout,
    set: &ParitySet,
) -> Result<()> {
    let sound = || {
        require(clean(pool, set, ""), "the disks reported errors")?;
        require(
            (set.groups().flat_map(|(_, group)| group))
                .all(|m| still_on_it(pool, set, &m.member_guid)),
            "a disk was disconnected",
        )
    };
    let resyncing = super::missed::let_go(pool, layout, set, sound)?;
    // Stopped arrays don't show what is still to be looked at here.
    let key = rejoined(pool, &set.home_id);
    j.replace(&key, &true)?;
    super::missed::stop(pool, set, resyncing, sound)?;
    j.replace(&key, &false)
}

pub(in super::super) fn activate(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
    cached: bool,
    hold: bool,
) -> Result<Option<bool>> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    // An open set is not looked at again.
    if !s.behind.is_empty() && !opened(pool, set)? {
        s.behind.clear();
    }
    s.apart = None;
    if s.set.is_none() && !opened(pool, set)? {
        let volumes = volumes_to_read(pool, set, members);
        if checksums::wait_for(j.intents(), pool, &set.home_id, volumes)? {
            return Ok(None);
        }
    }
    let record = s.set.is_none().then(|| read(j, pool, &set.home_id));
    if let Some(Err(e)) = &record {
        tracing::warn!(pool,home=%set.home_id,%e,"missing session proof, checking the whole set");
        if let Err(e) = j.replace(&rejoined(pool, &set.home_id), &true) {
            tracing::warn!(pool,home=%set.home_id,%e,"full check could not be recorded");
            return Ok(None);
        }
        newest().insert((pool.into(), set.home_id.clone()), Newest::Unread);
    }
    let known = newest().contains_key(&(pool.into(), set.home_id.clone()));
    if unproven(j, pool, &set.home_id) && (!known || !opened(pool, set)?) {
        newest().insert((pool.into(), set.home_id.clone()), Newest::Unread);
        take_reports(j, pool, set)?;
    }
    let present = |m: &super::ParityMember| {
        m.absent.0 || members.iter().any(|d| d.records_guid == m.member_guid)
    };
    let all_there = || set.groups().all(|(_, group)| group.iter().all(present));
    let unread = unread(pool, &set.home_id);
    let hold = hold && !(unread && all_there());
    let cut = |r: Session| r.brief || (r.open && r.proves(set));
    if hold && record.is_some_and(|r| r.is_ok_and(|r| !cut(r))) {
        // The proof of the last clean stop stays unused until the disk is back.
        let result = assemble_parity_set_ex(j, pool, set, members, None, cached, false, true);
        return Ok(result
            .inspect_err(
                |e| tracing::warn!(pool, home = %set.home_id, %e, "parity set not readable"),
            )
            .ok());
    }
    if s.set.is_none()
        && !set.dual()
        && let Ok(record) = read(j, pool, &set.home_id)
        && record.goes_on(j, pool, set)
        && (switching(j, pool, set, &record)
            || (record.without != set.absent() || !record.fits) && !opened(pool, set)?)
    {
        let lost = record.without != set.absent();
        match s.fit(j, pool, set, members, &record) {
            Ok(()) if lost => {
                tracing::info!(pool, home = %set.home_id, "parity set goes on without a member");
            }
            Ok(()) => {}
            Err(e) => {
                tracing::warn!(pool, home = %set.home_id, %e, "protection of the parity set not changed");
                if switching(j, pool, set, &record) {
                    // Its arrays may have no protection now. The next try goes on.
                    return Ok(None);
                }
            }
        }
    }
    let live = s.admitted.is_some();
    take_behind(pool, &set.home_id);
    let result: Result<bool> = (|| {
        if s.in_use() {
            return s.healthy(pool, set).map(|()| false);
        }
        let first = s.set.is_none();
        let eligible = s.open(j, pool, set)? && set.state == ParitySetState::Ready;
        let prepare = s.brief && !eligible && (first || !opened(pool, set)?);
        // A restart must see the full check before we consume the short one.
        if prepare {
            j.replace(&rejoined(pool, &set.home_id), &true)?;
        }
        if prepare || first && s.marked {
            s.brief = false;
            s.write(j, pool, set, false, true)?;
        }
        // Until every member holds the union, another cut needs the full
        // read and parity repair used for a set brought back together.
        let joined = if prepare {
            Some(super::missed::collect(pool, set, members))
        } else {
            None
        };
        let ro = assemble_parity_set_ex(
            j,
            pool,
            set,
            members,
            eligible
                .then(|| (s.events.clone(), s.tier_events.clone()))
                .as_ref(),
            cached,
            live,
            hold || unread || prepare,
        );
        if let Some(joined) = joined
            && matches!(ro, Ok(true))
        {
            match joined.and_then(super::missed::install) {
                Ok(()) => {
                    // The marks now cover any writes made by tree log replay.
                    if !hold && !unread {
                        // Btrfs remembers a read-only block device for the
                        // lifetime of the mount, even after md allows writes.
                        let dir = mount_path(pool, &set.home_id);
                        let md = md_device_path(pool, &set.home_id);
                        if !cached {
                            super::super::guard::verified_unmount_opt(
                                &dir,
                                Some(&set.fs_uuid),
                                Some(&md),
                            )?;
                        }
                        allow_writes(pool, set)?;
                        if !cached {
                            mount_root(&md, &dir, "ro")?;
                        }
                    }
                    j.replace(&rejoined(pool, &set.home_id), &false)?;
                    s.brief = true;
                }
                Err(e) => {
                    newest().insert((pool.into(), set.home_id.clone()), Newest::Unread);
                    tracing::warn!(pool,home=%set.home_id,%e,"a full check follows");
                }
            }
        }
        if ro? {
            return Ok(true);
        }
        healthy(pool, set, false, false)?;
        require(
            s.kept_count(pool, set)?,
            "md events changed during activation",
        )?;
        Ok(false)
    })();
    let result = result.and_then(|ro| match ro {
        false if !live => super::flush::opened(pool, set).map(|()| false),
        ro => Ok(ro),
    });
    if matches!(result, Ok(false)) {
        // The headers move on from here.
        super::together::forget(j, pool, &set.home_id)?;
        s.behind.clear();
        protection::cache_stripes(pool, set);
        return Ok(Some(false));
    }
    if live && result.as_ref().is_err_and(pending) {
        return result.map(Some);
    }
    let mut behind = take_behind(pool, &set.home_id);
    if behind.is_empty() {
        behind = std::mem::take(&mut s.behind);
    }
    let left_behind = !live && !behind.is_empty();
    if left_behind {
        // The parity may not match what was saved last. Only a person can
        // decide to go on with that.
        s.intact = false;
    }
    if let Err(e) = s.incident(j, pool, set) {
        if s.retry_withdrawal {
            return Err(e);
        }
        // Keep retrying persistence without isolating unrelated areas. This home
        // has no admission and its exports and mount are confirmed withdrawn.
        tracing::warn!(pool,home=%set.home_id,%e,"parity incident persistence pending");
        return Ok(None);
    }
    if left_behind {
        // Only now that the incident is saved: a loss next to an intact parity
        // would be gone on from without asking.
        tracing::warn!(pool, home = %set.home_id, ?behind, "disks stopped before the others");
        s.behind = behind;
    }
    if let Err(e) = result {
        tracing::warn!(pool,home=%set.home_id,%e,"parity activation withheld");
        return Ok(None);
    }
    Ok(Some(true))
}

pub(in super::super) fn inspect<T>(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    probe: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let h = home(pool, &set.home_id);
    let mut s = in_time(j, pool, &set.home_id, &h)?;
    let result = probe();
    // A repair checks a home that it still has to mount. Nothing is saved
    // there, and the check finds out by itself what is missing.
    if let Err(e) = &result
        && s.may_end()
    {
        // Whoever has the lock can be waiting for this state.
        if j.looks() {
            drop(s);
            j.decide(|| {
                let mut s = in_time(j, pool, &set.home_id, &h)?;
                if s.may_end() {
                    tracing::warn!(pool, home = %set.home_id, %e, "parity saving stopped");
                    s.incident(j, pool, set)?;
                }
                Ok(())
            })?;
        } else {
            tracing::warn!(pool, home = %set.home_id, %e, "parity saving stopped");
            s.incident(j, pool, set)?;
        }
    }
    result
}

pub(in super::super) fn validate<T>(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    check: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let h = home(pool, &set.home_id);
    let mut s = in_time(j, pool, &set.home_id, &h)?;
    // Asking for writes is no reason to give up a running check.
    require(!s.running, "parity home is being checked")?;
    if s.is_apart() || s.halfway(j, pool, set) || s.waits(pool, set) {
        return Err(unavailable("parity set is being opened again"));
    }
    let result = (|| {
        require(
            s.admitted(j, pool, set),
            "parity home requires a verified scrub",
        )?;
        s.healthy(pool, set)?;
        require(
            s.in_use() || s.undisturbed(pool, set, LIVE_TIMEOUT)?,
            "md events changed since parity check",
        )?;
        check()
    })();
    if let Err(e) = &result
        && !pending(e)
    {
        if s.admitted.is_some() {
            tracing::warn!(pool, home = %set.home_id, %e, "parity saving stopped");
        }
        s.incident(j, pool, set)?;
    }
    result
}

pub(in super::super) fn mount_origin<T>(
    j: &Journal,
    pool: &str,
    layout: &super::super::Layout,
    id: &str,
    ro: bool,
    mount: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let Some(set) = layout.parity_sets.iter().find(|p| p.home_id == id) else {
        return mount();
    };
    if ro {
        let h = home(pool, &set.home_id);
        let mut s = h.lock().map_err(unavailable)?;
        let result = mount();
        if result.is_err() {
            s.incident(j, pool, set)?;
        }
        return result;
    }
    // A set that can't be closed is reported as such by its incident.
    validate(j, pool, set, mount)
}

pub(in super::super) fn writable(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    validate(j, pool, set, || {
        super::super::failpoint("parity-foreground-probe")?;
        require(
            super::super::linux::mounted_rw(&mount_path(pool, &set.home_id), &set.fs_uuid)?,
            "matching parity set is not mounted writable",
        )
    })
}

pub(in super::super) fn sync_readonly(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    inspect(j, pool, set, || {
        let root = mount_path(pool, &set.home_id);
        require(
            mounted(&root, &set.fs_uuid, 5)?,
            "parity home unmounted before close",
        )?;
        if !super::super::activation::option(&root, "ro")? {
            command("btrfs", &["filesystem", "sync", &root])?;
            super::super::damage::refuse(j, pool, &root, &set.fs_uuid)?;
            command("mount", &["-o", "remount,ro", &root])?;
        }
        require(
            mounted(&root, &set.fs_uuid, 5)? && super::super::activation::option(&root, "ro")?,
            "parity close remount failed",
        )
    })
}

pub(in super::super) fn reopen(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    validate(j, pool, set, || {
        require(mounted(&dir, &set.fs_uuid, 5)?, "missing parity root")?;
        super::super::ssd_tier::use_up_closed_mirror(pool, &set.home_id, j)?;
        command("mount", &["-o", "remount,rw", &dir])?;
        require(
            super::super::activation::option(&dir, "rw")?,
            "failed to restore parity writes",
        )
    })
}

pub(in super::super) fn begin(j: &Journal, pool: &str, set: &ParitySet) -> Result<u64> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    s.admitted = None;
    s.intact = false;
    s.fits = false;
    s.paused = Some(Pause::CheckInterrupted);
    // Its result needs a record, even if the pool has not opened the set yet.
    s.running = true;
    s.incident(j, pool, set)?;
    s.monitoring = true;
    s.began = true;
    Ok(s.generation)
}

/// Only this admitted session can keep writing while md fills a spare. A
/// restarted worker has no such proof and uses the ordinary closed recovery.
struct Copying {
    digest: String,
    target: String,
    member: Option<ParityMember>,
    joining: bool,
}

pub(super) fn begin_copy(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    digest: &str,
    target: &str,
) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(
        s.admitted(j, pool, set) && !s.running && !s.checking && s.monitoring,
        "no open parity session",
    )?;
    healthy(pool, set, true, false)?;
    let md = md_dir(&md_device_path(pool, &set.home_id))?;
    require(
        md_field(&md, "consistency_policy")? == "ppl",
        "missing partial parity log",
    )?;
    s.copying = Some(Copying {
        digest: digest.into(),
        target: target.into(),
        member: None,
        joining: false,
    });
    s.checking = true;
    Ok(())
}

pub(super) fn copying(pool: &str, set: &ParitySet, digest: &str, target: &str) -> bool {
    home(pool, &set.home_id).lock().is_ok_and(|s| {
        s.in_use()
            && s.set.as_ref() == Some(set)
            && s.copying
                .as_ref()
                .is_some_and(|c| c.digest == digest && c.target == target)
    })
}

/// No answer leaves the slot undecided until the next membership check.
pub(super) fn manage_spare(pool: &str, md: &str, change: Vec<String>) -> Option<Result<()>> {
    let md = md.to_owned();
    // A task stuck in kernel I/O can outlive SIGKILL. Give it its own
    // scope so stopping the server never waits for the device to return.
    let unit = format!("--unit=enzimos-spare-{pool}.scope");
    media::in_time(&format!("spare {pool}"), media::AWAKE, move || {
        let mut args = vec![
            "--scope",
            "--quiet",
            "--collect",
            &unit,
            "-p",
            "PartOf=enzimos-server-system.service",
            "-p",
            "RuntimeMaxSec=25s",
            "-p",
            "KillSignal=SIGKILL",
            "--",
            "mdadm",
            "--manage",
            &md,
        ];
        args.extend(change.iter().map(String::as_str));
        command("systemd-run", &args).map(drop)
    })
}

/// Keep checking the original members while mdadm changes the empty slot.
pub(super) fn change_spare(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    member: &ParityMember,
    action: &'static str,
    dev: &str,
) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(s.in_use() && s.admitted(j, pool, set), INTERRUPTED)?;
    s.healthy(pool, set)?;
    let copy = s.copying.as_mut().ok_or_else(|| invalid(INTERRUPTED))?;
    require(copy.target == member.member_guid, "the spare changed")?;
    copy.member = Some(member.clone());
    copy.joining = true;
    drop(s);

    let md = md_device_path(pool, &set.home_id);
    let result = manage_spare(pool, &md, vec![action.into(), dev.into()]);
    let mut s = h.lock().map_err(unavailable)?;
    let Some(result) = result else {
        super::super::writers::cohort::fence_home(pool, &set.fs_uuid);
        if let Err(e) = s.invalidate(j, pool, set) {
            tracing::warn!(pool, %e, "could not record the interrupted disk change");
        }
        return Err(rebuild::unknown_spare());
    };
    let copy = s.copying.as_mut().ok_or_else(|| invalid(INTERRUPTED))?;
    copy.joining = false;
    result?;
    s.healthy(pool, set)
}

/// A batch can finish with the earlier layout even after publication.
pub(super) fn filled(pool: &str, before: &ParitySet) -> Result<bool> {
    let h = home(pool, &before.home_id);
    let s = h.lock().map_err(unavailable)?;
    let Some(set) = s.set.as_ref() else {
        return Ok(false);
    };
    if s.admitted.is_none() || set.md_uuid != before.md_uuid || set.fs_uuid != before.fs_uuid {
        return Ok(false);
    }
    if s.copying.is_some() || complete(&set.members) {
        s.healthy(pool, set)?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn end_copy(pool: &str, id: &str) {
    let h = home(pool, id);
    let mut s = h.lock().unwrap_or_else(|e| e.into_inner());
    if s.copying.take().is_some() {
        s.checking = false;
    }
}

pub(super) fn publish_copy(
    j: &Journal,
    pool: &str,
    before: &ParitySet,
    after: &ParitySet,
) -> Result<()> {
    let h = home(pool, &before.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(s.in_use() && s.admitted(j, pool, before), INTERRUPTED)?;
    let member = s
        .copying
        .as_ref()
        .and_then(|c| c.member.as_ref())
        .ok_or_else(|| invalid(INTERRUPTED))?;
    require(
        before == after || after.members.contains(member),
        "the spare changed",
    )?;
    healthy(pool, after, false, false)?;
    s.count(pool, after)?;
    s.write(j, pool, after, true, true)?;
    s.set = Some(after.clone());
    s.copying = None;
    s.checking = false;
    Ok(())
}

/// Starts a check that lets people go on saving. Returns false when the set
/// can't be saved to now and has to be proven first.
pub(in super::super) fn begin_in_use(j: &Journal, pool: &str, set: &ParitySet) -> Result<bool> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    let ready = s.admitted(j, pool, set) && !s.running;
    s.checking |= ready;
    Ok(ready)
}

pub(super) fn in_use(pool: &str, id: &str) -> bool {
    home(pool, id).lock().is_ok_and(|s| s.in_use())
}

/// Lets md go on with a copy unless the set is being closed. A close takes the
/// same lock, so that nothing starts after its last count.
pub(super) fn go_on(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let s = h.lock().map_err(unavailable)?;
    require(
        s.in_use() && s.admitted(j, pool, set) && !super::super::writers::cohort::stopping(),
        INTERRUPTED,
    )?;
    reshape::live::thaw(&md_device_path(pool, &set.home_id))
}

/// The records name the new disk now, which already has all data. `settle` has
/// to follow, as the counters still are those of the old members.
pub(super) fn publish_swap(
    j: &Journal,
    pool: &str,
    before: &ParitySet,
    after: &ParitySet,
) -> Result<()> {
    let h = home(pool, &before.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(s.in_use() && s.admitted(j, pool, before), INTERRUPTED)?;
    s.write(j, pool, after, true, true)?;
    s.set = Some(after.clone());
    Ok(())
}

/// Ends a copy whose set stopped saving.
pub(super) fn leave_copy(pool: &str, id: &str) {
    let h = home(pool, id);
    let mut s = h.lock().unwrap_or_else(|e| e.into_inner());
    if s.admitted.is_none() {
        s.checking = false;
    }
}

/// Changes the arrays of a set while people save to it. `settle` has to follow.
pub(in super::super) fn change_in_use(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    change: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    require(
        s.admitted(j, pool, set) && !s.running && !s.checking,
        "the set is not open for saving",
    )?;
    s.healthy(pool, set)?;
    s.set = Some(set.clone());
    s.checking = true;
    change()
}

pub(in super::super) fn require_in_use(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let s = h.lock().map_err(unavailable)?;
    require(
        s.admitted(j, pool, set),
        "saving stopped during the check because of a problem",
    )
}

/// After a start, a home that waits for a check is opened from an array that
/// can't be written to. A check needs one that can.
pub(in super::super) fn allow_writes(pool: &str, set: &ParitySet) -> Result<()> {
    require(
        !unread(pool, &set.home_id),
        "the last save has to be read first",
    )?;
    require(
        set.ready.is_none()
            || super::super::ready::covers(set, Some(super::super::ready::array(pool, set)? * 2)),
        "the array is larger than what is prepared",
    )?;
    for md in span::all_tier_md_paths(pool, set) {
        if reshape::sys(&md, "array_state")?.starts_with("read") {
            command("mdadm", &["--readwrite", &md])?;
        }
    }
    Ok(())
}

pub(in super::super) fn opened_readonly(pool: &str, set: &ParitySet) -> Result<bool> {
    for md in span::all_tier_md_paths(pool, set) {
        let open = std::path::Path::new(&md)
            .try_exists()
            .map_err(unavailable)?;
        if open && reshape::sys(&md, "array_state")? == "readonly" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn stop_check(pool: &str, set: &ParitySet) -> Result<()> {
    if partner::beside(set).is_some() {
        return reshape::live::freeze(&md_device_path(pool, &set.home_id));
    }
    for md in span::all_tier_md_paths(pool, set) {
        if reshape::sys(&md, "sync_action")? != "idle" {
            command("mdadm", &["--action=idle", &md])?;
        }
    }
    Ok(())
}

/// md goes on with a check when the service is killed, and refuses another one
/// until it is over.
fn stop_leftover(pool: &str, set: &ParitySet) -> Result<()> {
    for md in span::all_tier_md_paths(pool, set) {
        if reshape::sys(&md, "sync_action")? == "check" {
            command("mdadm", &["--action=idle", &md])?;
        }
    }
    Ok(())
}

/// Edits wait at most this long for the end of a check, apart from the last
/// reading of the counters. Samba gives up after 15 seconds.
const PAUSE: Duration = Duration::from_secs(6);

enum Unsettled {
    Busy(crate::operation::Refusal),
    /// The counters differ although nothing is being written.
    Differs(crate::operation::Refusal),
}

// Pauses edits briefly so md flushes final counters; if it times out, edits resume and settling retries later.
pub(in super::super) fn settle(mount: &IntentMount, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut rest = 2;
    let mut differed = false;
    loop {
        // Leaves little to write while edits wait.
        let _ = command("sync", &["-f", &mount_path(pool, &set.home_id)]);
        let e = match settle_once(mount, pool, set, &h, differed)? {
            None => return Ok(()),
            Some(Unsettled::Busy(e)) => {
                differed = false;
                e
            }
            Some(Unsettled::Differs(e)) => {
                differed = true;
                e
            }
        };
        tracing::info!(pool, home = %set.home_id, %e, "the end of the check is tried again");
        for _ in 0..rest {
            if !h.lock().map_err(unavailable)?.in_use() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        rest = (rest * 2).min(30);
    }
}

fn settle_once(
    mount: &IntentMount,
    pool: &str,
    set: &ParitySet,
    h: &Mutex<State>,
    differed: bool,
) -> Result<Option<Unsettled>> {
    let mut start = Instant::now();
    let turn = Journal::before_hush(mount.clone()).and_then(|mut j| {
        start = Instant::now();
        j.hush(PAUSE / 2)?;
        Ok(j)
    });
    let mut s = h.lock().map_err(unavailable)?;
    if !s.in_use() {
        // The server stops, or a problem ended the saving.
        s.checking = false;
        return Ok(None);
    }
    let j = match turn {
        Ok(j) => j,
        Err(e) => return Ok(Some(Unsettled::Busy(e))),
    };
    let end = start + PAUSE;
    let settled = (|| {
        if !sync_until(mount_path(pool, &set.home_id), end)? {
            return Ok(Some(Unsettled::Busy(unavailable("the disks are busy"))));
        }
        let mut hold = None;
        match s.recount(pool, set, end, &mut hold)? {
            None => j
                .quietly(|j| s.write(j, pool, set, true, true))
                .map(|()| None),
            Some(Unsettled::Differs(e)) if differed => Err(e),
            later => Ok(later),
        }
    })();
    match &settled {
        Ok(Some(_)) => {}
        Ok(None) => s.checking = false,
        Err(_) => {
            // Edits still wait here.
            let closed = s.incident(&j, pool, set);
            s.checking = false;
            closed?;
        }
    }
    drop(j);
    tracing::info!(pool, home = %set.home_id, ms = start.elapsed().as_millis(), "edits waited for the end of the check");
    settled
}

/// A slow sync may finish after edits have resumed.
fn sync_until(path: String, end: Instant) -> Result<bool> {
    let (done, wait) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("parity-sync".into())
        .spawn(move || {
            let synced: std::io::Result<()> =
                std::fs::File::open(&path).and_then(|f| rustix::fs::syncfs(&f).map_err(Into::into));
            let _ = done.send(synced);
        })
        .map_err(unavailable)?;
    match wait.recv_timeout(end.saturating_duration_since(Instant::now())) {
        Ok(synced) => synced.map(|()| true).map_err(unavailable),
        Err(_) => Ok(false),
    }
}

/// Lets md repair what it marked before the last save was cut off. Returns false
/// if the set needs a full check instead.
pub(in super::super) fn repair_marked(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
) -> Result<bool> {
    let h = home(pool, &set.home_id);
    if unproven(j, pool, &set.home_id) || !h.lock().is_ok_and(|s| s.brief) {
        return Ok(false);
    }
    let arrays = span::all_tier_md_paths(pool, set);
    let repaired = (|| {
        for md in &arrays {
            if reshape::sys(md, "consistency_policy")? != "bitmap" {
                return Ok(false);
            }
        }
        let copies = partner::beside(set).is_some();
        allow_writes(pool, set)?;
        for md in &arrays {
            if !resynced(md, copies)? {
                return Ok(false);
            }
        }
        rebuild_spoiled(pool, set, members)?;
        Ok(healthy(pool, set, false, false).is_ok())
    })();
    if super::super::writers::cohort::stopping() {
        return repaired;
    }
    let mut s = h.lock().map_err(unavailable)?;
    if matches!(repaired, Ok(true)) {
        s.count(pool, set)?;
        return Ok(true);
    }
    // What follows has to look at everything, also after a restart.
    s.brief = false;
    s.write(j, pool, set, false, true)?;
    if let Err(e) = repaired {
        tracing::warn!(pool, home = %set.home_id, %e, "a full check follows");
    }
    Ok(false)
}

/// Has a check that is cut off from now on followed by one that reads everything.
pub(in super::super) fn before_repair(j: &Journal, pool: &str, area: &str) -> Result<()> {
    for (_, h) in snapshot().into_iter().filter(|((p, _), _)| p == pool) {
        let mut s = h.lock().map_err(unavailable)?;
        if let Some(set) = s.set.clone().filter(|set| set.fs_uuid == area) {
            s.brief = false;
            s.write(j, pool, &set, false, true)?;
        }
    }
    Ok(())
}

/// Waits until md has made an array consistent, but not for a copy to a new
/// disk, which stays paused. False if a disk is missing.
pub(super) fn resynced(md: &str, copies: bool) -> Result<bool> {
    if copies {
        reshape::live::thaw(md)?;
    }
    let mut whole = true;
    let runs = |action: String| action != "idle" && (!copies || action == "resync");
    // An array that nobody may write to also calls itself idle.
    while reshape::sys(md, "resync_start")? != "none"
        || runs(reshape::sys(md, "sync_action")?)
        || reshape::sys(md, "array_state")?.starts_with("read")
    {
        require(
            !super::super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        if reshape::sys(md, "degraded")? != "0" {
            whole = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if copies {
        reshape::live::freeze(md)?;
    }
    Ok(whole)
}

/// After the check of a set in use, `settle` has to follow. Nobody waits for a
/// `planned` one.
pub(in super::super) fn check(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    cache: Option<&Cache>,
    planned: bool,
) -> Result<ScrubProof> {
    let h = home(pool, &set.home_id);
    let in_use = {
        let mut s = h.lock().map_err(unavailable)?;
        s.checking = true;
        s.brief = false;
        s.admitted.is_some()
    };
    let result = if in_use {
        Ok(())
    } else {
        allow_writes(pool, set).and_then(|()| stop_leftover(pool, set))
    }
    .and_then(|()| check_twice(pool, set, cache, planned && in_use))
    .and_then(|proof| {
        if !unproven(j, pool, &set.home_id) || proof.degraded_during_check {
            return Ok(proof);
        }
        // A row that was being written when the disks went has no right parity.
        if proof.mismatch_cnt == 0 {
            return Ok(proof);
        }
        super::rebuild::derive(pool, set, 0)?;
        check_twice(pool, set, cache, false)
    });
    if in_use {
        return result;
    }
    let mut s = h.lock().map_err(unavailable)?;
    s.checking = false;
    if result
        .as_ref()
        .is_ok_and(|proof| verify_scrub_completion(proof).is_ok())
    {
        s.events = events(pool, set)?;
        s.tier_events = span::all_extra_tier_events(pool, set)?;
    }
    result
}

/// md writes a block that fails its checksum again. Only a second check that
/// finds no more of them shows that the disk kept the new contents.
fn check_twice(
    pool: &str,
    set: &ParitySet,
    cache: Option<&Cache>,
    planned: bool,
) -> Result<ScrubProof> {
    let count = || {
        mappings(pool, set)
            .into_iter()
            .map(|(dm, _)| {
                Ok((
                    dm.clone(),
                    super::super::ssd_tier::dm_integrity_mismatches(&dm)?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>>>()
    };
    let mut before = count()?;
    let mut proof = run_verified_md_check(pool, set, cache, planned)?;
    let mut after = count()?;
    // Wrong parity or a lost disk is worse than a bad block, and the caller
    // locks the set for it.
    let damaged = |proof: &ScrubProof| proof.mismatch_cnt > 0 || proof.degraded_during_check;
    if after != before && !damaged(&proof) {
        before = after;
        proof = run_verified_md_check(pool, set, cache, false)?;
        after = count()?;
    }
    if damaged(&proof) {
        return Ok(proof);
    }
    require(
        after == before,
        "a disk keeps returning damaged data. Shut the server down, disconnect the disk that reports errors, and start again. Then go on without it and repair the pool with a new disk",
    )?;
    if verify_scrub_completion(&proof).is_ok() {
        let mut known = REPAIRED.lock().map_err(unavailable)?;
        for (dm, member) in mappings(pool, set) {
            let n = after[&dm];
            let news = n.saturating_sub(known.of(&dm)?);
            if news > 0 {
                *proof.repaired.entry(member).or_default() += news;
            }
            known.set(dm, n)?;
        }
        if let Err(e) = known.save() {
            tracing::warn!(%e, "a restart of the service will ask for another check");
        }
    }
    Ok(proof)
}

pub(in super::super) const INTERRUPTED: &str = "The check was interrupted. Start it again.";

fn unchanged(s: &State, j: &Journal, pool: &str, set: &ParitySet, generation: u64) -> Result<()> {
    let record = read(j, pool, &set.home_id)?;
    require(
        generation != u64::MAX
            && s.generation == generation
            && generation == record.generation
            && record.fs_uuid == set.fs_uuid
            && record.md_uuid == set.md_uuid
            && record.open
            && record.verified.is_none(),
        INTERRUPTED,
    )
}

/// Keep the generation only in this repair worker. A restart loses it and
/// does the full closed check, just as an earlier server would.
pub(super) fn seal_for_copy(j: &Journal, pool: &str, set: &ParitySet) -> Result<u64> {
    seal_healthy(j, pool, set)?;
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    let record = read(j, pool, &set.home_id)?;
    require(
        s.set.is_none()
            && record.generation == s.generation
            && record.proves(set)
            && record.sealed(j, pool, &set.home_id),
        INTERRUPTED,
    )?;
    // Consume the seal before changing membership. Inventory must see an
    // ordinary fenced home while the mount is intentionally absent.
    s.incident(j, pool, set)?;
    Ok(s.generation)
}

/// The complete new membership has been proved in the same repair. Replace
/// the old event sample before the usual guarded transition to saving.
pub(super) fn resume_copy(j: &Journal, pool: &str, set: &ParitySet, generation: u64) -> Result<()> {
    allow_writes(pool, set)?;
    {
        let h = home(pool, &set.home_id);
        let mut s = h.lock().map_err(unavailable)?;
        unchanged(&s, j, pool, set, generation)?;
        s.count(pool, set)?;
    }
    finish(j, pool, set, generation, None, || restore(pool, set))
}

pub(in super::super) fn finish<T>(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
    generation: u64,
    cache: Option<&Cache>,
    restore: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    let result = (|| {
        unchanged(&s, j, pool, set, generation)?;
        let brief = s.brief;
        check_source(pool, set, cache)?;
        healthy(pool, set, false, false)?;
        require(
            s.kept_count(pool, set)?,
            "md events changed during filesystem scrub",
        )?;
        s.running = false;
        protection::cache_stripes(pool, set);
        super::flush::opened(pool, set)?;
        s.write(j, pool, set, true, true)?;
        super::super::pause("parity-before-restore");
        let value = restore()?;
        super::super::pause("parity-after-restore");
        check_source(pool, set, cache)?;
        healthy(pool, set, false, false)?;
        require(s.kept_count(pool, set)?, "md events changed during restore")?;
        if !brief && let Err(e) = j.consume(&attempt(pool, &set.home_id)) {
            tracing::warn!(pool, %e, "previous fault check still recorded");
        }
        if !brief && let Err(e) = super::super::pool_check::passed(j, pool, &set.fs_uuid) {
            tracing::warn!(pool, %e, "an old check result stays");
        }
        Ok(value)
    })();
    if result.is_err() {
        // Another check would end the same way, so it must not start by itself,
        // not even after a restart. A newer change has its own reason.
        if s.generation == generation && s.admitted.is_none() {
            s.fail();
        }
        s.stop_saving(j, pool, set, true)?;
    }
    result
}

pub(in super::super) fn fault_by_fs(
    j: &Journal,
    pool: &str,
    area: &str,
    fault: bool,
) -> Result<()> {
    let mut stopped = false;
    for ((p, _), h) in snapshot() {
        if p != pool {
            continue;
        }
        let mut s = h.lock().map_err(unavailable)?;
        if let Some(set) = s.set.clone()
            && set.fs_uuid == area
            && s.monitoring
        {
            s.stop_saving(j, pool, &set, fault)?;
            stopped = true;
        }
    }
    if fault && !stopped {
        super::super::damage::report(j, pool, area)?;
    }
    Ok(())
}

pub(in super::super) fn retire(pool: &str, id: &str) {
    let h = home(pool, id);
    let mut state = h.lock().unwrap_or_else(|e| e.into_inner());
    *state = State::default();
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(pool.into(), id.into()));
}

pub(in super::super) fn retire_pool(pool: &str) {
    for (p, id) in snapshot().keys() {
        if p == pool {
            retire(pool, id);
        }
    }
}

pub(in super::super) fn observe_loss(
    j: &Journal,
    pool: &str,
    required: impl FnOnce() -> Result<Vec<Member>>,
) -> Result<(Vec<String>, Result<()>)> {
    let homes: Vec<_> = snapshot()
        .into_iter()
        .filter(|((p, _), _)| p == pool)
        .map(|(_, h)| h)
        .collect();
    let mut guards = homes
        .iter()
        .map(|h| h.lock().map_err(unavailable))
        .collect::<Result<Vec<_>>>()?;
    let members = match required().and_then(|members| {
        require(
            !members.is_empty() || !guards.iter().any(|s| s.monitoring),
            "missing active parity member map",
        )?;
        Ok(members)
    }) {
        Ok(members) => members,
        Err(e) => {
            let mut result = Err(e);
            for s in &mut guards {
                if s.monitoring
                    && let Some(set) = s.set.clone()
                {
                    result = s.incident(j, pool, &set).and(result);
                }
            }
            return result;
        }
    };
    let mut lost = members
        .iter()
        .filter(|m| !absence::attached(m))
        .map(|m| m.records_guid.clone())
        .collect::<Vec<_>>();
    let mut result = Ok(());
    for s in &mut guards {
        if let Err(e) = s.dropped_late(j, pool) {
            tracing::warn!(pool, %e, "nothing proves that a stopped disk can go");
        }
    }
    let mut dropped = BTreeSet::new();
    for s in guards.iter_mut().filter(|s| s.intact) {
        let Some((disk, since)) = s.dropped.clone() else {
            continue;
        };
        if !members.iter().any(|m| m.records_guid == disk) {
            continue;
        }
        if absence::noted(pool, &disk) {
            if !lost.contains(&disk) {
                dropped.insert(disk);
            }
            continue;
        }
        let set = s.set.as_ref().filter(|_| !lost.contains(&disk));
        let failed = set.filter(|set| faulty(pool, set).is_some_and(|f| f.contains(&disk)));
        let Some(set) = failed else {
            s.dropped = None;
            continue;
        };
        if !still_on_it(pool, set, &disk) {
            // It was away for a moment, and is compared like any other disk.
            s.dropped = None;
            lost.push(disk);
        } else if since.elapsed() >= absence::UNPLUGGING {
            dropped.insert(disk);
        }
    }
    let meanwhile = absence::stopped_meanwhile(j, pool).unwrap_or_default();
    let mut waiting = meanwhile.clone();
    let mut out = BTreeSet::new();
    waiting.retain(|disk| {
        let known = |m: &Member| m.records_guid == *disk;
        if members.is_empty() {
            return true;
        }
        if lost.contains(disk) || !members.iter().any(known) {
            return false;
        }
        let sets = guards.iter().filter_map(|s| s.set.as_ref());
        let mut unknown = false;
        for set in sets.filter(|set| set.has_member(disk)) {
            match runs_without(pool, set, disk) {
                Some(true) => {
                    out.insert(disk.clone());
                }
                Some(false) => {}
                None => unknown = true,
            }
        }
        unknown || out.contains(disk) || !guards.iter().any(|s| s.set.is_some())
    });
    let any = !waiting.is_empty() || !dropped.is_empty();
    if any && super::super::jobs::any_open(j, pool).unwrap_or(true) {
        waiting.append(&mut dropped);
    } else {
        dropped.append(&mut out);
    }
    // The owner decided to go on without it.
    let failing = failing::asked(pool).filter(|disk| {
        let layout = absence::known_layout(j, pool).unwrap_or_default();
        let sets = layout.iter().flat_map(|l| {
            l.parity_sets
                .iter()
                .filter(|set| !l.home_given_up(&set.fs_uuid))
        });
        let mut sets = sets.filter(|set| set.has_member(disk));
        let others = guards.iter().filter_map(|s| Some(&s.dropped.as_ref()?.0));
        let free = (others.chain(&dropped).chain(&waiting)).all(|other| other == disk)
            && !super::super::jobs::any_open(j, pool).unwrap_or(true)
            && sets.all(|set| guards.iter().any(|s| s.can_leave(j, pool, set)));
        if !free {
            failing::refuse(pool);
        }
        free
    });
    dropped.extend(failing.clone());
    if !dropped.is_empty() {
        let all = dropped.iter().chain(&lost).cloned().collect();
        let leaves = absence::can_leave(j, pool, &all);
        if leaves.as_ref().is_ok_and(|leaves| *leaves) {
            // First, as a stopped disk alone could be taken back after a restart.
            let noted = failing
                .as_ref()
                .map_or(Ok(()), |disk| failing::note(j, pool, disk));
            match noted.and_then(|()| absence::note_stopped(j, pool, &dropped)) {
                Ok(()) => {
                    waiting.retain(|disk| !dropped.contains(disk));
                    lost.extend(dropped);
                }
                Err(e) => result = Err(e),
            }
        } else {
            // The disk stays in until the others can do without it, or the owner
            // decides.
            tracing::warn!(pool, ?dropped, ?leaves, "a stopped disk can't leave yet");
            guards.iter_mut().for_each(|s| s.dropped = None);
            failing::refuse(pool);
            waiting.retain(|disk| !dropped.contains(disk));
        }
    }
    if waiting != meanwhile {
        if !waiting.is_empty() {
            tracing::warn!(pool, disks = ?waiting, "disks stopped working during a paused change");
        }
        if let Err(e) = absence::keep_meanwhile(j, pool, &waiting) {
            result = Err(e);
        }
    }
    for s in &mut guards {
        if let Some(set) = s.set.clone()
            && s.monitoring
            && set.has_member_in(&lost)
        {
            s.leaving = s.admitted(j, pool, &set) && s.healthy(pool, &set).is_ok();
            result = s.incident(j, pool, &set).and(result);
        }
    }
    Ok((lost, result))
}

fn snapshot() -> Homes {
    HOMES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(in super::super) fn watch(j: Option<&Journal>) -> Result<()> {
    let mut result = Ok(());
    for ((p, _), h) in snapshot() {
        let pool = p.as_str();
        let mut s = h.lock().map_err(unavailable)?;
        let previous = s.quiet.take();
        let Some(set) = s.set.clone() else { continue };
        if s.is_apart() {
            continue;
        }
        if !s.monitoring && !s.retry_incident {
            if s.retry_withdrawal {
                result = s.withdraw(pool, &set, Ok(())).and(result);
            }
            continue;
        }
        let Some(j) = j else {
            super::super::writers::cohort::fence_home(pool, &set.fs_uuid);
            s.admitted = None;
            s.monitoring = false;
            s.generation = s.generation.saturating_add(1);
            result = s
                .withdraw(pool, &set, Err(unavailable("parity journal unavailable")))
                .and(result);
            continue;
        };
        if s.retry_incident {
            let saved = s.write(j, pool, &set, false, true);
            result = s.withdraw(pool, &set, saved).and(result);
            continue;
        }
        let observed = s.healthy(pool, &set).and_then(|()| {
            if s.admitted.is_some() {
                require(s.admitted(j, pool, &set), "parity proof unavailable")?;
                // Only periodic header reads can wait. Admission and the live
                // kernel checks still run, including on the first new edit.
                if !s.in_use() {
                    use super::super::{quiet, writers::cohort::Cohort};
                    let idle = !s.running && !s.checking && Cohort::no_edits(pool, &set.fs_uuid);
                    if idle && previous.is_some() && previous == quiet::arrays(pool, &set, false) {
                        s.quiet = previous;
                    } else {
                        let after = if idle {
                            quiet::arrays(pool, &set, true)
                        } else {
                            None
                        };
                        match s.undisturbed(pool, &set, LIVE_TIMEOUT) {
                            Err(e) if pending(&e) => (),
                            same => {
                                require(same?, "parity events changed")?;
                                s.quiet = after;
                            }
                        }
                    }
                }
                let dir = mount_path(pool, &set.home_id);
                if !mounted(&dir, &set.fs_uuid, 5)? {
                    require(
                        super::super::writers::cohort::Cohort::lookup_home(pool, &set.fs_uuid)
                            .is_none(),
                        "active parity writer mount disappeared",
                    )?;
                }
            }
            Ok(())
        });
        if let Err(e) = observed {
            tracing::warn!(pool,home=%set.home_id,%e,"parity health check failed");
            result = s.incident(j, pool, &set).and(result);
        }
    }
    result
}

// Closes every home with a clean-stop proof so the next start skips the full check.
pub(in super::super) fn shutdown(
    mount: IntentMount,
    pools: &BTreeSet<String>,
    last: bool,
) -> Result<()> {
    // No home mutex is held here. Allow a short status read or withdrawal
    // to finish, then revalidate the pinned mount before closing sessions.
    let j = Journal::for_dispatch(mount)?;
    for (pool, _) in snapshot().into_keys() {
        if let Err(e) = reshape::note_stop(&j, &pool) {
            tracing::warn!(pool, %e, "a disk change waits for the owner after the restart");
        }
    }
    let mut ready = Vec::new();
    for ((pool, _), h) in snapshot() {
        let mut s = h.lock().map_err(unavailable)?;
        let Some(set) = s.set.clone() else { continue };
        if s.admitted.is_none() {
            s.excuse(&j, &pool, super::super::writers::cohort::failed_by_stop)?;
            continue;
        }
        // The job already requires a check on restart. A spare that stopped
        // answering must not hold shutdown in a second, unbounded remount.
        if s.copying.is_some() {
            continue;
        }
        let settled = s.settle_down(&pool, &set);
        drop(s);
        match settled {
            Err(e) if last => {
                tracing::warn!(pool, home = %set.home_id, %e, "parity home not closed, it needs a check at the next start");
            }
            settled => {
                settled?;
                ready.push((pool, set, h));
            }
        }
    }
    for (pool, set, h) in ready {
        let mut s = h.lock().map_err(unavailable)?;
        if let Err(e) = s.close(&j, &pool, &set) {
            tracing::warn!(pool, home = %set.home_id, %e, "parity home needs a check at the next start");
            if let Err(e) = s.incident(&j, &pool, &set) {
                tracing::warn!(pool, home = %set.home_id, %e, "parity incident not recorded");
            }
        }
    }
    for pool in pools {
        super::super::ssd_tier::close_mirrors(pool, &j);
    }
    // Nothing may open a closed home again before this process has ended.
    std::mem::forget(j);
    Ok(())
}

/// Whether this set is open with a proof, and no check of it is running.
pub(in super::super) fn healthy_open(j: &Journal, pool: &str, set: &ParitySet) -> Result<bool> {
    let h = home(pool, &set.home_id);
    let s = h.lock().map_err(unavailable)?;
    Ok(!s.checking && !s.running && s.admitted(j, pool, set))
}

/// Close one healthy set the way a shutdown does, so that it can go on without
/// a disk that stopped early.
pub(in super::super) fn seal_healthy(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    let end = Instant::now() + PAUSE;
    let settled = loop {
        match s.settle_down(pool, set) {
            Err(e) if pending(&e) && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(200));
            }
            settled => break settled,
        }
    };
    let failed = match settled {
        Ok(()) => match s.close(j, pool, set) {
            Ok(()) => return Ok(()),
            Err(e) => s.incident(j, pool, set).err().unwrap_or(e),
        },
        // Nothing was closed yet, so saving goes on.
        Err(e) => restore(pool, set).err().unwrap_or(e),
    };
    super::super::ssd_tier::hold_write_back(pool, &set.home_id, false)?;
    Err(failed)
}

// Enroll/drop tiers in the active session before reopening SMB writers so post-growth writes do not freeze.
pub(in super::super) fn sync_tiers(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    let h = home(pool, &set.home_id);
    let mut s = h.lock().map_err(unavailable)?;
    // Before the set is opened, this would hide that the last stop was unclean,
    // and no check would start.
    if s.set.is_none() {
        return Ok(());
    }
    s.set = Some(set.clone());
    if s.admitted.is_some() {
        healthy(pool, set, false, false)?;
        s.events = events(pool, set)?;
        s.tier_events = span::all_extra_tier_events(pool, set)?;
        s.write(j, pool, set, true, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::smart_pools::policy::{LayoutPolicy, PresetTemplate, Recipe};
    use crate::storage::smart_pools::records::{Absent, ParityTier, TierKind};

    /// `watch` looks at the homes of every test that uses the shared map.
    static SHARED: Mutex<()> = Mutex::new(());
    fn alone() -> MutexGuard<'static, ()> {
        SHARED.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fixture() -> (tempfile::TempDir, Journal, ParitySet) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("pools/p")).unwrap();
        let journal = Journal::fixture(dir.path());
        let set = ParitySet {
            home_id: "home".into(),
            md_uuid: "md".into(),
            fs_uuid: "fs".into(),
            data_offset_sectors: 4096,
            chunk_bytes: RAID5_CHUNK_BYTES,
            member_bytes: 1 << 30,
            state: ParitySetState::Ready,
            policy: LayoutPolicy::from_template(PresetTemplate::Safe),
            members: vec![],
            extra_tiers: vec![],
            ready: None,
            marks: None,
        };
        (dir, journal, set)
    }

    #[test]
    fn only_a_closed_matching_proof_survives_restart() {
        let (_dir, j, set) = fixture();
        let mut s = State::default();
        assert!(!State::default().open(&j, "p", &set).unwrap());
        for legacy in [None, Some(false), Some(true)] {
            j.replace(&path("p", "home"), &legacy).unwrap();
            assert!(!State::default().open(&j, "p", &set).unwrap());
        }
        s.invalidate(&j, "p", &set).unwrap();
        s.write(&j, "p", &set, true, false).unwrap();
        let mut other = set.clone();
        other.fs_uuid = "different".into();
        assert!(!State::default().open(&j, "p", &other).unwrap());
        s.write(&j, "p", &set, true, false).unwrap();
        let mut live = State::default();
        assert!(live.open(&j, "p", &set).unwrap());
        assert!(live.admitted(&j, "p", &set));
        assert!(!State::default().open(&j, "p", &set).unwrap());
    }

    #[test]
    fn a_set_that_misses_a_disk_opens_with_its_proof() {
        let (_dir, j, mut set) = fixture();
        set.members = (0..3)
            .map(|slot| ParityMember {
                absent: Absent(slot == 0),
                member_guid: format!("member-{slot}"),
                lv_uuid: String::new(),
                dm_uuid: String::new(),
                provided_data_sectors: 1,
                sector_size: 512,
                tag_size: 4,
                journal_size: 1,
                verified: true,
            })
            .collect();
        let close = || {
            let mut s = State {
                events: vec![7, 7],
                ..Default::default()
            };
            s.invalidate(&j, "p", &set).unwrap();
            s.events = vec![7, 7];
            s.write(&j, "p", &set, true, false).unwrap();
        };
        close();
        assert!(State::default().open(&j, "p", &set).unwrap());
        close();
        let mut fewer = set.clone();
        fewer.members[1].absent = Absent(true);
        assert!(!State::default().open(&j, "p", &fewer).unwrap());
    }

    #[test]
    fn a_set_brought_together_needs_a_full_check() {
        let (_dir, j, mut set) = fixture();
        set.home_id = "rejoined".into();
        let close = || {
            let mut s = State::default();
            s.invalidate(&j, "p", &set).unwrap();
            s.write(&j, "p", &set, true, false).unwrap();
        };
        let opens = || State::default().open(&j, "p", &set).unwrap();
        note_rejoined(&j, "p", &set.home_id, BTreeSet::new()).unwrap();
        close();
        assert!(!opens());
        prove(&j, "p", &set.home_id).unwrap();
        close();
        assert!(opens());
    }

    #[test]
    fn a_cut_off_set_with_two_spares_needs_the_full_check_only_without_a_disk() {
        for missing in [false, true] {
            let (_dir, j, mut set) = fixture();
            set.policy.recipe = Recipe::Parity { p: 2 };
            set.members = (0..4)
                .map(|slot| ParityMember {
                    absent: Absent(missing && slot == 0),
                    member_guid: format!("member-{slot}"),
                    lv_uuid: String::new(),
                    dm_uuid: String::new(),
                    provided_data_sectors: 1,
                    sector_size: 512,
                    tag_size: 4,
                    journal_size: 1,
                    verified: true,
                })
                .collect();
            let mut s = State {
                generation: 1,
                events: vec![7; 4],
                ..State::default()
            };
            s.write(&j, "p", &set, true, true).unwrap();
            let mut next = State::default();
            assert!(!next.open(&j, "p", &set).unwrap());
            assert_eq!(next.brief, !missing);
        }
    }

    #[test]
    fn a_tier_added_at_the_start_leads_to_a_check() {
        let _alone = alone();
        for open in [true, false] {
            let (_dir, j, mut set) = fixture();
            set.home_id = format!("grown-{open}");
            State::default().write(&j, "p", &set, true, open).unwrap();
            set.extra_tiers.push(ParityTier {
                tier_index: 1,
                kind: TierKind::Raid1Mirror,
                md_uuid: "tier".into(),
                devid: 2,
                data_offset_sectors: 4096,
                chunk_bytes: 0,
                member_bytes: 1 << 30,
                state: ParitySetState::Ready,
                members: vec![],
            });
            sync_tiers(&j, "p", &set).unwrap();
            let h = home("p", &set.home_id);
            assert!(!h.lock().unwrap().open(&j, "p", &set).unwrap());
            assert!(interrupted("p", &set.home_id));
        }
    }

    #[test]
    fn failed_incident_write_preserves_the_open_session_across_restart() {
        let (dir, j, set) = fixture();
        let mut s = State::default();
        s.invalidate(&j, "p", &set).unwrap();
        s.write(&j, "p", &set, true, true).unwrap();
        let parent = dir.path().join("pools/p");
        let hidden = dir.path().join("hidden");
        std::fs::rename(&parent, &hidden).unwrap();
        assert!(s.incident(&j, "p", &set).is_err());
        assert!(s.retry_incident);
        std::fs::rename(&hidden, &parent).unwrap();
        assert!(!s.admitted(&j, "p", &set));
        assert!(!State::default().open(&j, "p", &set).unwrap());
        s.incident(&j, "p", &set).unwrap();
        assert!(!s.retry_incident);
        assert!(read(&j, "p", "home").unwrap().verified.is_none());
    }

    #[test]
    fn incident_after_md_proof_invalidates_completion_even_if_save_fails() {
        let (dir, j, set) = fixture();
        let mut s = State::default();
        s.invalidate(&j, "p", &set).unwrap();
        let generation = s.generation;
        unchanged(&s, &j, "p", &set, generation).unwrap();
        let parent = dir.path().join("pools/p");
        let hidden = dir.path().join("hidden");
        std::fs::rename(&parent, &hidden).unwrap();
        assert!(s.invalidate(&j, "p", &set).is_err());
        std::fs::rename(&hidden, &parent).unwrap();
        assert!(unchanged(&s, &j, "p", &set, generation).is_err());
        s.invalidate(&j, "p", &set).unwrap();
        assert!(unchanged(&s, &j, "p", &set, generation).is_err());
    }

    #[test]
    fn a_set_taken_apart_on_purpose_is_not_a_fault() {
        let _alone = alone();
        let (dir, j, set) = fixture();
        let h = home("apart", &set.home_id);
        std::fs::create_dir_all(dir.path().join("pools/apart")).unwrap();
        let mut s = h.lock().unwrap();
        s.set = Some(set.clone());
        s.generation = 1;
        s.write(&j, "apart", &set, true, true).unwrap();
        s.apart = Instant::now().checked_sub(APART);
        assert!(!s.is_apart());
        s.apart = Some(Instant::now());
        drop(s);
        watch(Some(&j)).unwrap();
        assert!(h.lock().unwrap().admitted(&j, "apart", &set));
        retire("apart", &set.home_id);
    }

    #[test]
    fn a_check_cut_off_by_a_stop_is_not_a_fault() {
        let (_dir, j, set) = fixture();
        for (by_stop, paused) in [(true, Pause::UncleanStop), (false, Pause::Fault)] {
            let mut s = State {
                set: Some(set.clone()),
                ..State::default()
            };
            s.write(&j, "p", &set, true, true).unwrap();
            s.invalidate(&j, "p", &set).unwrap();
            let excused: fn(Instant) -> bool = if by_stop { |_| true } else { |_| false };
            s.excuse(&j, "p", excused).unwrap();
            let mut next = State::default();
            assert!(!next.open(&j, "p", &set).unwrap());
            assert!(next.paused == Some(paused));
            // Its disks were all gone at once and are back.
            check_after_loss(&j, "p", &set).unwrap();
            assert_eq!(unproven(&j, "p", &set.home_id), !by_stop);
        }
    }

    #[test]
    fn fault_needs_agreement_then_one_full_check_even_across_a_restart() {
        let (_dir, j, set) = fixture();
        let mut s = State {
            set: Some(set.clone()),
            generation: 1,
            ..State::default()
        };
        s.fail();
        s.write(&j, "p", &set, false, true).unwrap();
        assert!(
            s.retry_fault(&j, "p", &set, || Err(invalid("headers differ")))
                .is_err()
        );
        assert!(!s.interrupted());
        s.retry_fault(&j, "p", &set, || Ok(())).unwrap();
        assert!(s.interrupted() && !s.brief && !s.admitted(&j, "p", &set));
        let mut next = State::default();
        assert!(!next.open(&j, "p", &set).unwrap());
        assert!(next.interrupted() && !next.brief);
        next.fail();
        next.write(&j, "p", &set, false, true).unwrap();
        let mut restarted = State::default();
        assert!(!restarted.open(&j, "p", &set).unwrap());
        restarted
            .retry_fault(&j, "p", &set, || unreachable!())
            .unwrap();
        assert!(!restarted.interrupted());
        restarted.check_again();
        assert!(restarted.interrupted() && !restarted.brief);
    }

    #[test]
    fn a_set_whose_disks_were_all_gone_is_checked_once_the_last_one_is_back() {
        let (_dir, j, mut set) = fixture();
        set.members = (0..3)
            .map(|i| ParityMember {
                member_guid: i.to_string(),
                lv_uuid: String::new(),
                dm_uuid: String::new(),
                provided_data_sectors: 0,
                sector_size: 4096,
                tag_size: 4,
                journal_size: 0,
                verified: true,
                absent: Absent(false),
            })
            .collect();
        let mut s = State {
            set: Some(set.clone()),
            ..State::default()
        };
        s.write(&j, "p", &set, true, true).unwrap();
        s.invalidate(&j, "p", &set).unwrap();
        let starts = || unproven(&j, "p", &set.home_id);
        check_when_whole(&j, "p", &set, |_| true).unwrap();
        assert!(!starts(), "another fault stays with the owner");
        note_gone(&j, "p", &set).unwrap();
        check_when_whole(&j, "p", &set, |m| m != "0").unwrap();
        assert!(!starts(), "a disk is still missing");
        check_when_whole(&j, "p", &set, |_| true).unwrap();
        assert!(starts());
    }

    #[test]
    fn only_short_recovery_defers_the_first_read_only_share() {
        let start = Instant::now();
        let mut s = State {
            paused: Some(Pause::UncleanStop),
            brief: true,
            ..State::default()
        };
        assert!(s.defer_share(start));
        s.began = true;
        s.running = true;
        assert!(s.defer_share(start + Duration::from_secs(10)));
        assert!(!s.defer_share(start + Duration::from_secs(40)));
        s.brief = false;
        assert!(!s.defer_share(start));
        s.brief = true;
        s.running = false;
        assert!(!s.defer_share(start));
    }

    #[test]
    fn only_a_close_cut_short_is_checked_by_itself_after_a_restart() {
        let (_dir, j, set) = fixture();
        for (closing, paused) in [(true, Pause::UncleanStop), (false, Pause::Fault)] {
            let mut s = State {
                set: Some(set.clone()),
                generation: 1,
                ..State::default()
            };
            s.write(&j, "p", &set, true, true).unwrap();
            s.began = true;
            if closing {
                s.leave_unproven();
            } else {
                s.admitted = None;
                s.paused = Some(Pause::CheckInterrupted);
                s.fail();
            }
            assert_eq!(s.began, !closing);
            s.invalidate(&j, "p", &set).unwrap();
            let mut next = State::default();
            assert!(!next.open(&j, "p", &set).unwrap());
            assert!(next.paused == Some(paused) && !next.intact);
        }
    }

    #[test]
    fn failed_open_cannot_replay_a_closed_record() {
        let (_dir, j, set) = fixture();
        let mut s = State::default();
        s.invalidate(&j, "p", &set).unwrap();
        s.write(&j, "p", &set, true, false).unwrap();
        assert!(j.consume(&seal("p", "home")).unwrap());
        assert!(!read(&j, "p", "home").unwrap().open);
        assert!(!State::default().open(&j, "p", &set).unwrap());
    }

    #[test]
    fn unreadable_proof_revokes_admission_even_after_the_file_returns() {
        let _alone = alone();
        let (dir, j, mut set) = fixture();
        set.home_id = "probe".into();
        let h = home("p", "probe");
        {
            let mut s = h.lock().unwrap();
            s.invalidate(&j, "p", &set).unwrap();
            s.write(&j, "p", &set, true, true).unwrap();
        }
        let file = dir.path().join(path("p", "probe"));
        let old = std::fs::read(&file).unwrap();
        std::fs::write(&file, b"?").unwrap();
        assert!(unresolved(&j, "p", "probe"));
        std::fs::write(&file, old).unwrap();
        assert!(unresolved(&j, "p", "probe"));
        retire("p", "probe");
    }

    #[test]
    fn disturbed_records_lead_to_one_check_a_day() {
        let (_dir, j, set) = fixture();
        let mut s = State::default();
        s.write(&j, "p", &set, true, true).unwrap();
        s.check_again();
        s.invalidate(&j, "p", &set).unwrap();
        assert!(s.interrupted());
        let mut restarted = State::default();
        assert!(!restarted.open(&j, "p", &set).unwrap());
        assert!(restarted.interrupted());
        restarted.fail();
        assert!(!restarted.interrupted());
        let at = |now| first_today(&j, "p", "home", now).unwrap();
        assert!(at(1_000_000) && !at(1_080_000) && at(1_090_000));
    }

    #[test]
    fn unreadable_daily_check_record_counts_as_checked_today() {
        let (dir, j, _set) = fixture();
        let path = dir.path().join("pools/p/parity-recheck-home");
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(!first_today(&j, "p", "home", 1_000_000).unwrap());
        assert_eq!(
            j.single::<u64>("pools/p/parity-recheck-home").unwrap(),
            1_000_000
        );
        assert!(!first_today(&j, "p", "home", 1_080_000).unwrap());
        assert!(first_today(&j, "p", "home", 1_090_000).unwrap());
    }

    #[test]
    fn physical_loss_invalidates_only_the_affected_check_before_pool_persistence() {
        let _alone = alone();
        let (_dir, j, mut set) = fixture();
        set.home_id = "physical".into();
        let member = crate::storage::smart_pools::tests::member(67);
        set.members.push(ParityMember {
            absent: Default::default(),
            member_guid: member.records_guid.clone(),
            lv_uuid: String::new(),
            dm_uuid: String::new(),
            provided_data_sectors: 1,
            sector_size: 512,
            tag_size: 4,
            journal_size: 1,
            verified: true,
        });
        let mut other = set.clone();
        other.home_id = "other".into();
        other.members[0].member_guid = "other".into();
        let g = begin(&j, "p", &set).unwrap();
        let sibling = begin(&j, "p", &other).unwrap();
        observe_loss(&j, "p", || Ok(vec![member]))
            .unwrap()
            .1
            .unwrap();
        assert!(unchanged(&home("p", "physical").lock().unwrap(), &j, "p", &set, g).is_err());
        unchanged(
            &home("p", "other").lock().unwrap(),
            &j,
            "p",
            &other,
            sibling,
        )
        .unwrap();
        retire("p", "physical");
        retire("p", "other");
    }

    #[test]
    fn offline_home_is_invalidated_once_and_removed_on_retirement() {
        let _alone = alone();
        let (dir, j, mut set) = fixture();
        std::fs::create_dir(dir.path().join("pools/off")).unwrap();
        set.home_id = "offline".into();
        let initial = begin(&j, "off", &set).unwrap();
        let probe = || observe_loss(&j, "off", || Err(invalid("unreadable member map")));
        assert!(probe().is_err());
        let generation = read(&j, "off", "offline").unwrap().generation;
        assert!(generation > initial);
        assert!(probe().is_err());
        assert_eq!(read(&j, "off", "offline").unwrap().generation, generation);
        retire("off", "offline");
        assert!(!snapshot().contains_key(&("off".into(), "offline".into())));
    }

    #[test]
    fn withdrawal_and_persistence_errors_are_both_fatal() {
        assert!(withdraw(Ok(()), Err(invalid("remount"))).is_err());
        assert!(withdraw(Err(invalid("journal")), Ok(())).is_err());
        let error = withdraw(Err(invalid("journal")), Err(invalid("probe"))).unwrap_err();
        assert!(error.to_string().contains("journal") && error.to_string().contains("probe"));
    }
}
