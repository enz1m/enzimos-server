//! What a missing disk takes away. Only homes with a part on it change: they
//! become read-only as long as every file can be read, and nothing is written
//! to them until the disk is proven unchanged or the owner continues without it.
use super::linux::{command, lvm, lvm_on, mounted};
use super::{
    Layout, Member, RecordDisk, Result, Revision, Store, activation, crypto, failing, growth,
    invalid, journal::Journal, parity, provision, readiness, require, unavailable, writers,
};
use crate::storage::silent::gone;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A disk that came back but is not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Returned {
    /// Its copies are older, or nothing proves that they are not.
    Different,
    /// It came and went too often to rely on it.
    Unreliable,
}

fn newest_key(pool: &str, fm: &super::ssd_tier::FastMirrorRecord) -> (String, String) {
    (pool.to_owned(), format!("newest-{}", fm.home_id))
}

fn copy_path(pool: &str) -> String {
    format!("pools/{pool}/fast-mirror-copy")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Waits {
    /// It will, once the disk has had time to come back.
    Pause,
    /// These folders have no copy anywhere else.
    OnlyCopy(Vec<String>),
    /// What is left of these folders may be older than the missing disk.
    Older(Vec<String>),
    /// All disks of these folders are back, and nothing says which are current.
    Unclear(Vec<String>),
    /// Folders whose SSD cache lost one of its two SSDs, and nothing says
    /// whether the other one has the newest files.
    OneSsd(Vec<String>),
    /// These folders were cut off in a write and may need the missing disk.
    CutOff(Vec<String>),
    /// Something else has to be finished or repaired first.
    Unfinished,
}

/// A loose cable or a controller reset is over by then.
const PAUSE: Duration = Duration::from_secs(30);
/// Disks can show up late after a start.
const START: Duration = Duration::from_secs(180);

#[derive(Default)]
struct Loss {
    complete: bool,
    since: Option<(Instant, BTreeSet<String>)>,
    told: bool,
    back: BTreeSet<String>,
    compared: bool,
    readable: Option<String>,
}

impl Loss {
    fn over(&self) -> bool {
        let pause = if self.complete { PAUSE } else { START };
        self.since
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= pause)
    }
}

static LOSSES: Mutex<BTreeMap<String, Loss>> = Mutex::new(BTreeMap::new());

fn losses() -> std::sync::MutexGuard<'static, BTreeMap<String, Loss>> {
    LOSSES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether these disks have been missing long enough. The pause starts again
/// when others go missing or some come back.
pub(super) fn waited(pool: &str, lost: &BTreeSet<String>) -> bool {
    let mut losses = losses();
    let loss = losses.entry(pool.to_owned()).or_default();
    if loss.since.as_ref().is_none_or(|(_, known)| known != lost) {
        loss.since = Some((Instant::now(), lost.clone()));
        loss.told = false;
    }
    loss.over()
}

/// After a disk came or went unnoticed by `waited`.
pub(super) fn pause_again(pool: &str) {
    if let Some(loss) = losses().get_mut(pool) {
        loss.since = None;
    }
}

/// True once when the pause is over, so that nobody waits for the next refresh.
pub(super) fn pause_over(pool: &str) -> bool {
    let mut losses = losses();
    let Some(loss) = losses.get_mut(pool).filter(|l| !l.told && l.over()) else {
        return false;
    };
    loss.told = true;
    true
}

const HOUR: i64 = 3600;
const RETURNS_PER_HOUR: usize = 2;

fn returned_path(pool: &str) -> String {
    format!("pools/{pool}/returned-disks")
}
fn unreliable_path(pool: &str) -> String {
    format!("pools/{pool}/unreliable-disks")
}
fn stopped_path(pool: &str) -> String {
    format!("pools/{pool}/stopped-disks")
}
fn stopped_meanwhile_path(pool: &str) -> String {
    format!("pools/{pool}/stopped-meanwhile")
}
fn name_path(pool: &str) -> String {
    format!("pools/{pool}/name")
}
fn returns_path(pool: &str) -> String {
    format!("pools/{pool}/disk-returns")
}

pub(super) fn attached(m: &Member) -> bool {
    !gone(crypto::raw(m)) && !gone(format!("/dev/disk/by-partuuid/{}", m.records_guid))
}

pub(super) fn incident(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    if activation::outstanding(j, pool)?.is_none() {
        return Ok(BTreeSet::new());
    }
    let (_, members): (String, Vec<String>) = j.single(&format!("pools/{pool}/loss-epoch"))?;
    Ok(members.into_iter().collect())
}

pub(super) fn only_cache_lost(j: &Journal, pool: &str, home_id: &str) -> Result<bool> {
    let Some(layout) = known_layout(j, pool)? else {
        return Ok(false);
    };
    let mut caches = layout.cache_attachments.iter();
    let Some(ca) = caches.find(|c| c.home_id == home_id) else {
        return Ok(false);
    };
    if layout.local.cache_waiting.get(home_id) == Some(&false) {
        return Ok(false);
    }
    let lost = incident(j, pool)?;
    let gone = |g: &str| {
        lost.contains(g) || !(layout.members.iter()).any(|m| m.records_guid == g && attached(m))
    };
    // The kernel can take a moment to let go of a pulled disk.
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let complete = super::ssd_tier::complete_without(pool, ca, &layout.members, gone, j)?;
        if complete || Instant::now() > until || !ca.cache_members.iter().any(|m| gone(m)) {
            return Ok(complete);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(super) fn changed(j: &Journal, pool: &str) -> Result<bool> {
    static SEEN: std::sync::Mutex<BTreeMap<String, BTreeSet<(String, bool)>>> =
        std::sync::Mutex::new(BTreeMap::new());
    let now = incident(j, pool)?
        .into_iter()
        .map(|g| {
            let there = !gone(format!("/dev/disk/by-partuuid/{g}"));
            (g, there)
        })
        .collect();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let before = seen.insert(pool.to_owned(), now);
    Ok(before.unwrap_or_default() != seen[pool])
}

// Serialize only the journal read-modify-write, never disk comparison.
static INCIDENT: Mutex<()> = Mutex::new(());

fn subtract(j: &Journal, pool: &str, returned: &BTreeSet<String>) -> Result<()> {
    let _guard = INCIDENT.lock().map_err(unavailable)?;
    let mut left = incident(j, pool)?;
    left.retain(|g| !returned.contains(g));
    j.replace(
        &format!("pools/{pool}/loss-epoch"),
        &(super::nonce()?, left),
    )
}

/// Remember these members as missing, together with those of an open incident.
pub(super) fn record(j: &Journal, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
    let _guard = INCIDENT.lock().map_err(unavailable)?;
    let mut members = incident(j, pool)?;
    if lost.is_subset(&members) {
        return Ok(());
    }
    members.extend(lost.iter().cloned());
    all_compared().retain(|(p, _)| p != pool);
    j.replace(
        &format!("pools/{pool}/loss-epoch"),
        &(super::nonce()?, members),
    )
}

#[derive(Default, Clone, Copy)]
struct Stopped {
    /// The others were read to have gone on without it.
    proven: bool,
    unreadable: bool,
}

/// Allow time for the kernel to report an unplug before treating an I/O error as disk failure.
pub(super) const UNPLUGGING: Duration = Duration::from_secs(3);

/// Disks that md dropped while they were connected. A new start knows nothing
/// of that and asks the owner.
static STOPPED: Mutex<BTreeMap<(String, String), Stopped>> = Mutex::new(BTreeMap::new());

fn stopped_now() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), Stopped>> {
    STOPPED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Remember connected disks that md dropped. Such a disk is never compared and
/// taken back.
pub(super) fn note_stopped(j: &Journal, pool: &str, disks: &BTreeSet<String>) -> Result<()> {
    let mut all = stopped(j, pool)?;
    // First, or `keep_stopped` would drop it from the record again.
    let mut now = stopped_now();
    for disk in disks {
        now.entry((pool.to_owned(), disk.clone())).or_default();
    }
    drop(now);
    let before = all.len();
    all.extend(disks.iter().cloned());
    if all.len() != before {
        j.replace(&stopped_path(pool), &all)?;
        tracing::warn!(pool, ?disks, "disks stopped working");
    }
    Ok(())
}

pub(super) fn noted(pool: &str, disk: &str) -> bool {
    stopped_now().contains_key(&(pool.to_owned(), disk.to_owned()))
}

/// Disks that stopped working while a change of the pool was paused. They stay in
/// until it is over.
pub(super) fn stopped_meanwhile(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    let path = stopped_meanwhile_path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(BTreeSet::new())
    }
}

pub(super) fn keep_meanwhile(j: &Journal, pool: &str, disks: &BTreeSet<String>) -> Result<()> {
    j.replace(&stopped_meanwhile_path(pool), disks)
}

/// Whether every folder keeps its files without these disks, and nothing else
/// has to finish first. A loss during a paused change would close the pool, and
/// the change could not go on.
pub(super) fn can_leave(j: &Journal, pool: &str, disks: &BTreeSet<String>) -> Result<bool> {
    if super::jobs::any_open(j, pool)? {
        return Ok(false);
    }
    let Some(layout) = known_layout(j, pool)? else {
        return Ok(false);
    };
    all_readable(j, pool, layout, disks)
}

fn all_readable(
    j: &Journal,
    pool: &str,
    mut layout: Layout,
    disks: &BTreeSet<String>,
) -> Result<bool> {
    layout.local.outdated =
        super::ssd_tier::outdated_without(pool, &layout.fast_mirrors, disks, j)?;
    let lost = |m: &str| disks.contains(m) || layout.lost(m);
    let mut stored = layout.folders.iter().map(|f| f.area.as_str());
    Ok(stored.all(|home| {
        layout.home_given_up(home)
            || !layout.home_uses(home, |m| disks.contains(m))
            || layout.home_readable(home, lost)
    }))
}

pub(super) fn stopped(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    let path = stopped_path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(BTreeSet::new())
    }
}

/// Mirrors that were read in full, with every bad block repaired from the other
/// copy, since this process started and since a disk was last lost. Nothing
/// else shows that their copies are the same: opening one for writing gives
/// both the same commit, even if a disk missed saves before.
static COMPARED: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

fn all_compared() -> std::sync::MutexGuard<'static, BTreeSet<(String, String)>> {
    COMPARED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn note_checked(pool: &str, area: &str) {
    all_compared().insert((pool.to_owned(), area.to_owned()));
}

/// Disks that came back older, while the others are proven to have everything
/// that is on them, with the homes that miss something there. Each comparison
/// finds that out anew.
type Compared = BTreeMap<(String, String), (String, BTreeSet<String>)>;
static ONLY_OLDER: Mutex<Compared> = Mutex::new(BTreeMap::new());
type Older = BTreeMap<(String, String), BTreeSet<String>>;

fn only_older() -> std::sync::MutexGuard<'static, Compared> {
    ONLY_OLDER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whole-array offers found by each comparison. An empty set records
/// an ordinary copy veto, which never authorizes reuse of that disk.
static ONLY_APART: Mutex<Older> = Mutex::new(BTreeMap::new());

fn only_apart() -> std::sync::MutexGuard<'static, Older> {
    ONLY_APART.lock().unwrap_or_else(|e| e.into_inner())
}

/// Homes that wait for the same, although no disk of the pool is missing.
static STOPPED_APART: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

pub(super) fn ask_to_bring_together(pool: &str, area: &str, asks: bool) {
    let mut homes = STOPPED_APART.lock().unwrap_or_else(|e| e.into_inner());
    let home = (pool.to_owned(), area.to_owned());
    if asks {
        homes.insert(home);
    } else {
        homes.remove(&home);
    }
}

/// Disks that stopped before the others of a parity set, and the homes that
/// keep them in the pool.
#[derive(Clone, Default, PartialEq, Eq)]
struct Held {
    disks: BTreeSet<String>,
    homes: BTreeSet<String>,
}

static HELD: Mutex<BTreeMap<String, Held>> = Mutex::new(BTreeMap::new());

fn held(pool: &str) -> Held {
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.get(pool).cloned().unwrap_or_default()
}

/// Whether a disk stays in only because other homes still need it.
pub(super) fn holds_disks(pool: &str) -> bool {
    !held(pool).disks.is_empty()
}

/// What was still held as `first` was put to the owner. Until the owner decides,
/// the closed sets are not looked at again.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Next {
    first: BTreeSet<String>,
    disks: BTreeSet<String>,
    homes: BTreeSet<String>,
    closed: BTreeSet<String>,
}

fn next_path(pool: &str) -> String {
    format!("pools/{pool}/next-to-leave")
}

pub(super) fn held_names(j: &Journal, pool: &str, layout: &Layout) -> Option<serde_json::Value> {
    let mut held = held(pool);
    let mut waiting = BTreeSet::new();
    if held.disks.is_empty()
        && let Ok(true) = j.exists(&next_path(pool))
        && let Ok(next) = j.single::<Next>(&next_path(pool))
        && incident(j, pool).is_ok_and(|out| !next.first.is_empty() && next.first.is_subset(&out))
    {
        held = Held {
            disks: next.disks,
            homes: next.homes,
        };
        waiting = next.closed;
    }
    let members = layout.members.iter();
    let disks: Vec<_> = members
        .filter(|m| held.disks.contains(&m.records_guid))
        .map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial))
        .collect();
    let folders = folder_names(layout, |area| held.homes.contains(area));
    let cached = folder_names(layout, |area| {
        held.homes.contains(area)
            && layout
                .caches(area)
                .any(|c| c.cache_members.iter().any(|m| held.disks.contains(m)))
    });
    let workloads = folder_names(layout, |area| {
        held.homes.contains(area) && hosts_workloads(pool, area)
    });
    let compares = |area: &str| {
        let mut areas = layout.areas.iter();
        held.homes.contains(area)
            && areas.any(|a| a.fs_uuid == area && a.legs.len() > 1)
            && super::damage::checks_itself(j, pool, layout, area).unwrap_or_default()
    };
    let comparing = folder_names(layout, compares);
    let compared = layout.areas.iter().filter(|a| compares(&a.fs_uuid));
    let percent = compared
        .filter_map(|a| super::linux::scrub_percent(&activation::path(pool, &a.fs_uuid)))
        .min();
    let closed = folder_names(layout, |area| {
        let mut sets = layout.parity_sets.iter().filter(|s| s.fs_uuid == area);
        waiting.contains(area)
            || sets.any(|s| {
                parity::session::left_behind(pool, &s.home_id).is_ok_and(|b| !b.is_empty())
            })
    });
    (!disks.is_empty()).then(|| {
        serde_json::json!({"closed":closed,"disks":disks,"folders":folders,"cached":cached,"workloads":workloads,"comparing":comparing,"comparedPercent":percent})
    })
}

#[derive(PartialEq, Eq)]
enum Without {
    Fine,
    /// Its parity is right and has to be sealed first.
    Seal,
    /// Its copies have to be read and compared first.
    Compare,
    Needed,
}

type Behind<'a> = BTreeMap<&'a str, BTreeSet<String>>;

fn left_behind<'a>(pool: &str, layout: &'a Layout) -> Result<Behind<'a>> {
    let mut behind = BTreeMap::new();
    for set in &layout.parity_sets {
        let members = parity::session::left_behind(pool, &set.home_id)?;
        if !members.is_empty() {
            behind.insert(set.fs_uuid.as_str(), members.into_iter().collect());
        }
    }
    Ok(behind)
}

fn hosts_workloads(pool: &str, area: &str) -> bool {
    writers::cohort::Cohort::lookup_home(pool, area).is_some_and(|c| c.hosts_workloads())
}

fn ask<'a>(
    j: &Journal,
    pool: &str,
    layout: &'a Layout,
    behind: &Behind,
    area: &str,
    members: &BTreeSet<String>,
    out: &BTreeSet<String>,
) -> BTreeMap<&'a str, Without> {
    let gone = out.union(members).cloned().collect();
    let mut asked = BTreeMap::new();
    for home in layout.homes() {
        if home != area
            && !layout.home_given_up(home)
            && layout.home_uses(home, |m| members.contains(m))
        {
            let verdict = without(j, pool, layout, behind, area, home, &gone);
            let verdict = verdict.unwrap_or_else(|e| {
                tracing::warn!(pool, home, %e, "not known whether a folder needs a disk");
                Without::Needed
            });
            asked.insert(home, verdict);
        }
    }
    asked
}

fn independent(asked: &BTreeMap<&str, Without>) -> bool {
    let mut verdicts = asked.values();
    verdicts.all(|v| matches!(v, Without::Fine | Without::Seal))
}

/// Whether the other homes can be read without all of these disks.
fn spares(layout: &Layout, behind: &Behind, area: &str, gone: &BTreeSet<String>) -> bool {
    layout.homes().filter(|home| *home != area).all(|home| {
        let own = behind.get(home);
        let away =
            |m: &str| gone.contains(m) || layout.lost(m) || own.is_some_and(|b| b.contains(m));
        layout.home_readable(home, away)
    })
}

/// The disks behind in `area` that can leave now, with what the other homes
/// say. Where another home can't do without all of them, they leave one after
/// the other: the one that costs nothing, or else the one that stopped first.
fn next_out<'a>(
    j: &Journal,
    pool: &str,
    layout: &'a Layout,
    behind: &Behind,
    area: &str,
    out: &BTreeSet<String>,
) -> Result<(BTreeSet<String>, BTreeMap<&'a str, Without>)> {
    let all = &behind[area];
    let gone: BTreeSet<String> = out.union(all).cloned().collect();
    if gone.len() > out.len() + 1 && !spares(layout, behind, area, &gone) {
        let sets = layout.parity_sets.iter();
        let mut kept = None;
        for set in sets.filter(|s| s.fs_uuid == area) {
            for disk in parity::session::left_behind(pool, &set.home_id)? {
                let one = BTreeSet::from([disk]);
                if one.is_subset(out) {
                    continue;
                }
                let asked = ask(j, pool, layout, behind, area, &one, out);
                if independent(&asked) {
                    return Ok((one, asked));
                }
                if kept.is_none() && !asked.values().any(|v| *v == Without::Needed) {
                    kept = Some((one, asked));
                }
            }
        }
        if let Some(kept) = kept {
            return Ok(kept);
        }
    }
    Ok((all.clone(), ask(j, pool, layout, behind, area, all, out)))
}

fn seal_key(pool: &str, home: &str) -> (String, String) {
    (pool.to_owned(), format!("seal {home}"))
}

/// Its shares did not close, so people keep them for a while.
pub(super) fn seal_later(pool: &str, home: &str) {
    writers::settled(seal_key(pool, home), true);
}

/// The parity sets that `record_behind` would close now.
pub(super) fn to_seal(j: &Journal, pool: &str, layout: &Layout) -> Result<Vec<String>> {
    let behind = left_behind(pool, layout)?;
    let out = incident(j, pool)?;
    let mut homes = Vec::new();
    for (area, members) in &behind {
        if members.is_subset(&out) || !writers::due(&seal_key(pool, area)) {
            continue;
        }
        let (_, asked) = next_out(j, pool, layout, &behind, area, &out)?;
        if !independent(&asked) {
            continue;
        }
        let sets = layout.parity_sets.iter();
        let sets: Vec<_> = sets
            .filter(|s| asked.get(s.fs_uuid.as_str()) == Some(&Without::Seal))
            .collect();
        if sets
            .iter()
            .all(|s| writers::due(&seal_key(pool, &s.home_id)))
        {
            homes.extend(sets.iter().map(|s| s.home_id.clone()));
        }
    }
    Ok(homes)
}

/// Remember members that stopped before the others of their set as missing, so
/// that a person can go on without them. They stay in as long as any other home
/// needs them. Returns whether the pool has to be opened again.
pub(super) fn record_behind(j: &Journal, pool: &str, layout: &Layout) -> Result<bool> {
    let behind = left_behind(pool, layout)?;
    let mut out = incident(j, pool)?;
    let mut waits = Held::default();
    let mut closed = BTreeSet::new();
    let mut again = false;
    for (area, all) in &behind {
        if all.is_subset(&out) {
            continue;
        }
        let (members, asked) = next_out(j, pool, layout, &behind, area, &out)?;
        let ready = independent(&asked);
        // A set can still be readable without the group that needs the disk.
        let shut = || {
            let shut = close(pool, layout, area);
            writers::settled(seal_key(pool, area), shut.is_err());
            shut.inspect_err(|e| tracing::warn!(pool, area, %e, "folders not closed"))
                .is_ok()
        };
        if ready
            && writers::due(&seal_key(pool, area))
            && seal(j, pool, layout, &asked, &mut again)
            && shut()
        {
            record(j, pool, &members)?;
            out.extend(members);
            if !all.is_subset(&out) {
                let needs = |home: &&str| {
                    *home != *area && !layout.home_readable(home, |m| all.contains(m))
                };
                let homes = layout.homes().filter(needs);
                waits.homes.extend(homes.map(str::to_owned));
                waits.disks.extend(all.iter().cloned());
                closed.insert((*area).to_owned());
            }
            again = true;
            continue;
        }
        // While a folder needs the disk anyway, reading another one is no use.
        let useful = !asked.values().any(|v| *v == Without::Needed);
        for (home, verdict) in &asked {
            if *verdict == Without::Compare && useful {
                super::damage::report_unproven(j, pool, home)?;
            }
            if *verdict != Without::Fine && (ready || *verdict != Without::Seal) {
                waits.homes.insert((*home).to_owned());
            }
        }
        waits.disks.extend(all.iter().cloned());
        closed.insert((*area).to_owned());
    }
    if again {
        let next = Next {
            disks: waits.disks.difference(&out).cloned().collect(),
            homes: waits.homes.clone(),
            closed,
            first: out,
        };
        // Only the page reads it.
        if let Err(e) = j.replace(&next_path(pool), &next) {
            tracing::warn!(pool, %e, "the disks to replace next are not on record");
        }
    }
    if waits != held(pool) {
        tracing::warn!(pool, disks = ?waits.disks, homes = ?waits.homes, "other folders need these disks");
    }
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.insert(pool.to_owned(), waits);
    Ok(again)
}

/// Close the healthy parity sets for the loss, with the proof that they don't
/// need the disk. Sets `closed` once one of them has to be opened again.
fn seal(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    asked: &BTreeMap<&str, Without>,
    closed: &mut bool,
) -> bool {
    let sets = layout.parity_sets.iter();
    let sets: Vec<_> = sets
        .filter(|s| asked.get(s.fs_uuid.as_str()) == Some(&Without::Seal))
        .map(|s| (seal_key(pool, &s.home_id), s))
        .collect();
    // Closing one while another has to wait would repeat forever.
    if !sets.iter().all(|(key, _)| writers::due(key)) {
        return false;
    }
    for (key, set) in sets {
        let sealed = (|| {
            let cohort = writers::cohort::Cohort::lookup_home(pool, &set.fs_uuid);
            if let Some(c) = &cohort {
                require(c.close_admission()?, "writer still executing")?;
            }
            parity::session::seal_healthy(j, pool, set)?;
            *closed = true;
            if let Some(c) = cohort {
                c.forget();
            }
            release(pool, layout, &set.fs_uuid)
        })();
        writers::settled(key, sealed.is_err());
        if let Err(e) = sealed {
            tracing::warn!(pool, home = %set.home_id, %e, "parity set not closed for a lost disk");
            return false;
        }
    }
    true
}

fn without(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    behind: &Behind,
    area: &str,
    home: &str,
    gone: &BTreeSet<String>,
) -> Result<Without> {
    // Closing it would stop them hard. Whoever runs them has to pause them.
    if hosts_workloads(pool, home) {
        return Ok(Without::Needed);
    }
    let own = behind.get(home);
    let away = |m: &str| gone.contains(m) || layout.lost(m) || own.is_some_and(|b| b.contains(m));
    let cached = layout
        .caches(home)
        .any(|c| c.cache_members.iter().any(|m| gone.contains(m)));
    if cached || layout.local.damaged.contains(home) || !layout.home_readable(home, away) {
        return Ok(Without::Needed);
    }
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == home) {
        return Ok(if own.is_some() || parity::session::goes_on(j, pool, set) {
            Without::Fine
        } else if parity::session::healthy_open(j, pool, set)? {
            Without::Seal
        } else {
            Without::Needed
        });
    }
    if let Some(fm) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == home) {
        let gone: BTreeSet<String> = gone.iter().cloned().collect();
        let fine = super::ssd_tier::settled_without(pool, fm, &layout.members, &gone, j)?;
        return Ok(if fine { Without::Fine } else { Without::Needed });
    }
    let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == home) else {
        return Ok(Without::Needed);
    };
    let ahead = |g: &str| {
        let mut sets = layout.parity_sets.iter().filter(|p| p.fs_uuid == area);
        sets.any(|p| p.has_member(g)) && !behind.values().any(|b| b.contains(g))
    };
    if a.legs.iter().all(|leg| away(leg) || ahead(leg)) {
        return Ok(Without::Fine);
    }
    let compared = all_compared().contains(&(pool.to_owned(), home.to_owned()));
    // A disk that stays may have missed a save since then.
    let sound = || {
        let root = std::fs::File::open(activation::path(pool, home)).ok()?;
        writers::recent::new_errors(&root).ok()
    };
    Ok(if compared && sound() == Some(false) {
        Without::Fine
    } else {
        Without::Compare
    })
}

/// Withdraw one home without waiting for the store. Its files stay readable
/// once it is published again from the remaining disks.
fn isolate_home(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    writers::cohort::note_loss(pool, area);
    let withdrawn = match readiness::withdraw_home(pool, area) {
        Ok(()) => Ok(()),
        Err(e) => {
            tracing::warn!(pool, area, %e, "folders not closed, stopping their worker");
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                c.stop_worker()?;
            }
            readiness::withdraw_home(pool, area)
        }
    };
    let root = writers::home_mount_path(pool, layout, area)?;
    activation::protect(&root, area)?;
    withdrawn
}

pub(super) fn known_layout(j: &Journal, pool: &str) -> Result<Option<Layout>> {
    let head: Option<super::store::Decision> = j.single(&super::store::head(pool))?;
    Ok(head.and_then(|h| layout_of(j, pool, &h)))
}

pub(super) fn layout_of(j: &Journal, pool: &str, head: &super::store::Decision) -> Option<Layout> {
    let current = |s: &super::store::CachedLayoutSnapshot| head.revision == s.revision;
    // A service that just started has nothing in memory yet.
    super::store::get_cached_layout_snapshot(pool)
        .filter(current)
        .or_else(|| j.single(&format!("pools/{pool}/layout-cache")).ok())
        .filter(current)
        .map(|s| s.layout)
}

/// The lost disks that the pool has not decided to go on without, and its
/// layout. A decision records its layout a moment after itself.
fn still_lost(
    j: &Journal,
    pool: &str,
    lost: &BTreeSet<String>,
) -> Result<(BTreeSet<String>, Option<Layout>)> {
    let read = || j.single::<Option<super::store::Decision>>(&super::store::head(pool));
    let mut head = read()?;
    loop {
        let Some(now) = head else {
            return Ok((lost.clone(), None));
        };
        let left: BTreeSet<String> = (now.required.iter())
            .map(|m| &m.records_guid)
            .filter(|id| lost.contains(*id))
            .cloned()
            .collect();
        let layout = layout_of(j, pool, &now).or_else(|| {
            // Taking back a disk can advance the head without changing the
            // layout. While the cache catches up, isolate just its homes if
            // the cached body still matches the new decision byte for byte.
            let cached: super::store::CachedLayoutSnapshot =
                j.single(&format!("pools/{pool}/layout-cache")).ok()?;
            let bytes = super::records::encode(&cached.layout).ok()?;
            (super::records::digest(&bytes) == now.revision.digest).then_some(cached.layout)
        });
        if left.is_empty() || layout.is_some() {
            return Ok((left, layout));
        }
        let next = read()?;
        if next.as_ref().is_some_and(|d| d.revision == now.revision) {
            return Ok((left, None));
        }
        head = next;
    }
}

pub(super) fn layout_warning(pool: &str, missing: Option<&BTreeSet<String>>) -> bool {
    static LAST: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match missing {
        Some(disks) if last.get(pool) != Some(disks) => {
            last.insert(pool.to_owned(), disks.clone());
            true
        }
        Some(_) => false,
        None => {
            last.remove(pool);
            false
        }
    }
}

#[test]
fn missing_layout_is_reported_once_until_the_disks_change_or_recover() {
    let pool = "layout-warning";
    let failed: Result<()> = Err(invalid("folder remount failed"));
    assert!(super::news(pool, "isolation", &failed).is_some());
    assert!(super::news(pool, "isolation", &failed).is_none());
    assert!(super::news(pool, "isolation", &Ok(())).is_none());
    assert!(super::news(pool, "isolation", &failed).is_some());
    let mut disks = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
    assert!(layout_warning(pool, Some(&disks)));
    assert!(!layout_warning(pool, Some(&disks)));
    disks.remove("b");
    assert!(layout_warning(pool, Some(&disks)));
    assert!(!layout_warning(pool, None));
    assert!(layout_warning(pool, Some(&disks)));
}

/// Runs in the loss watcher. Homes that lost a disk stop accepting writes at
/// once. A layout that can't be read gives no way to tell them apart.
pub(super) fn isolate(j: &Journal, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
    let (lost, layout) = still_lost(j, pool, lost)?;
    if layout_warning(
        pool,
        (layout.is_none() && !lost.is_empty()).then_some(&lost),
    ) {
        tracing::warn!(
            pool,
            ?lost,
            "disks missing and the current layout is not known, closing the whole pool"
        );
    }
    if lost.is_empty() {
        return Ok(());
    }
    let Some(layout) = layout else {
        return activation::isolate_pool(pool);
    };
    let mut result = super::damage::record(j, pool, &layout).map(drop);
    for area in layout.homes() {
        if !layout.home_uses(area, |m| lost.contains(m)) {
            continue;
        }
        let open = writers::cohort::Cohort::lookup_home(pool, area).is_some_and(|c| c.admitting());
        let root = writers::home_mount_path(pool, &layout, area)?;
        let written = mounted(&root, area, 5)
            .and_then(|there| Ok(there && !activation::option(&root, "ro")?));
        // An unanswered question is no reason to leave a home open.
        if (open || written.unwrap_or(true))
            && let Err(e) = isolate_home(pool, &layout, area)
        {
            result = Err(e);
        }
    }
    result
}

pub(super) fn mapping(dev: &str) -> Result<Option<String>> {
    if !Path::new(dev).try_exists().map_err(unavailable)? {
        return Ok(None);
    }
    let name = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "name", dev],
    )?;
    Ok(Some(name.trim().to_owned()))
}

/// Volumes of this home on one member, whether or not the disk still answers.
fn volumes(pool: &str, layout: &Layout, m: &Member, area: &str, opening: bool) -> Vec<String> {
    let mut devs = Vec::new();
    if layout.areas.iter().any(|a| a.fs_uuid == area) {
        devs.push(activation::lv_path(pool, m, area));
    }
    for set in layout.parity_sets.iter().filter(|p| p.fs_uuid == area) {
        // A stale repair target can still have a volume outside the layout.
        // On return only activate tiers this disk actually belongs to.
        for (tier, members) in set.groups() {
            if !opening
                || members
                    .iter()
                    .any(|part| part.member_guid == m.records_guid)
            {
                devs.push(parity::span::tier_lv_path(pool, m, &set.home_id, tier));
            }
        }
    }
    for fm in layout.fast_mirrors.iter().filter(|f| f.fs_uuid == area) {
        devs.push(format!(
            "/dev/{}/{}",
            provision::vg(pool, m),
            super::ssd_tier::fast_mirror_lv_name(&fm.home_id)
        ));
    }
    let on_member = |c: &&super::ssd_tier::CacheAttachmentRecord| {
        c.cache_members.iter().any(|g| *g == m.records_guid)
    };
    for c in layout.caches(area).filter(on_member) {
        devs.push(format!(
            "/dev/{}/{}",
            provision::vg(pool, m),
            super::ssd_tier::cache_lv_name(&c.home_id)
        ));
    }
    devs
}

impl Layout {
    /// Lost disks that may hold newer files of this home, because one that is
    /// back stays in without being found current.
    pub(super) fn unproven(&self, area: &str, lost: &BTreeSet<String>) -> Vec<String> {
        let uses = |g: &&String| self.home_uses(area, |m| m == *g);
        let (away, back): (Vec<&String>, Vec<&String>) = self
            .local
            .missing
            .iter()
            .filter(uses)
            .partition(|g| lost.contains(*g));
        if back.is_empty() {
            return vec![];
        }
        away.into_iter().cloned().collect()
    }

    fn stale_volumes(&self, pool: &str, area: &str) -> Vec<String> {
        self.members
            .iter()
            .chain(&self.retired)
            .filter(|m| self.lost(&m.records_guid))
            // A part or a new disk that is being filled can be open as well.
            .filter(|m| {
                let mut sets = self.parity_sets.iter().filter(|p| p.fs_uuid == area);
                self.home_uses(area, |g| g == m.records_guid)
                    || self.areas.iter().any(|a| a.fs_uuid == area)
                    || sets.any(|p| p.has_member(&m.records_guid))
            })
            .flat_map(|m| volumes(pool, self, m, area, false))
            .filter(|dev| Path::new(dev).exists())
            .collect()
    }
}

/// Close a home completely, including what the kernel still holds of the lost
/// disk, so that it can be opened again from the disks that are there.
pub(super) fn release(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    readiness::stop_area_folders(pool, area)?;
    readiness::detach_area_folders(layout, area)?;
    let root = writers::home_mount_path(pool, layout, area)?;
    activation::protect(&root, area)?;
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        parity::session::take_apart(pool, set, || {
            parity::withdraw_and_close_parity_set(pool, set)
        })?;
    } else if let Some(fm) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == area) {
        super::ssd_tier::unmount_fast_mirror(pool, fm)?;
    } else if mounted(&root, area, 5)? {
        super::guard::verified_unmount(&root, area)?;
    }
    for c in layout.caches(area) {
        super::ssd_tier::stop_cache_kernel_stack_strict(pool, &c.home_id)?;
    }
    for dev in layout.stale_volumes(pool, area) {
        if let Some(name) = mapping(&dev)? {
            // Btrfs would go on listing the volume by its number and refuse
            // the next volume that gets the same one.
            if layout.areas.iter().any(|a| a.fs_uuid == area)
                && let Err(e) = command("btrfs", &["device", "scan", "--forget", &dev])
            {
                tracing::warn!(pool, area, %e, "Btrfs still lists a lost volume");
            }
            command("dmsetup", &["remove", &name])?;
        }
    }
    Ok(())
}

/// Brings a set together whose disks were gone at once, if the server went down
/// before that loss was on record.
pub(super) fn bring_together(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    set: &super::records::ParitySet,
) -> Result<()> {
    j.still()?;
    close(pool, layout, &set.fs_uuid)?;
    let changing = parity::rebuild::pending(j, pool)?.is_some();
    let out = parity::dropped_out(j, pool, set, &layout.members, changing)?;
    tracing::info!(pool, home = %set.home_id, ?out, "disks that were gone together are brought together");
    Ok(())
}

/// Goes back to a set that stopped without the disks it lost first, if they
/// turned out to miss something after it was brought together.
pub(super) fn part_again(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    set: &super::records::ParitySet,
) -> Result<()> {
    let lost = parity::session::refused(j, pool, &set.home_id)?;
    if lost.is_empty() {
        return Ok(());
    }
    j.still()?;
    close(pool, layout, &set.fs_uuid)?;
    if layout.home_given_up(&set.fs_uuid) {
        return Ok(());
    }
    // Rows that were being written then can be wrong, and the headers no longer
    // say so.
    parity::rebuild::note_forced(j, pool, &set.home_id)?;
    parity::part(j, pool, set, &layout.members, &lost)?;
    tracing::warn!(pool, home = %set.home_id, ?lost, "disks that were lost first are left out");
    parity::session::prove(j, pool, &set.home_id)
}

pub(super) fn close(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
        require(c.close_admission()?, "writer still executing")?;
        c.forget();
    }
    release(pool, layout, area)
}

/// Checksummed header fields that change with every commit.
pub(super) fn commit_of(dev: &str, a: &super::records::Area, leg: &str) -> Result<[u64; 5]> {
    let sb = command("btrfs", &["inspect-internal", "dump-super", dev])?;
    let (devid, uuid) = activation::super_identity(&sb, &a.fs_uuid)?;
    require(
        a.devices
            .get(leg)
            .is_some_and(|d| d.devid == devid && d.uuid == uuid),
        "a different volume came back",
    )?;
    let mut found = [0; 5];
    for (slot, key) in
        found
            .iter_mut()
            .zip(["generation", "root", "chunk_root", "log_root", "bytes_used"])
    {
        *slot = growth::field(&sb, key)?;
    }
    require(found[0] > 0, "unreadable commit")?;
    Ok(found)
}

fn returned_members(layout: &Layout) -> BTreeSet<String> {
    layout
        .members
        .iter()
        .filter(|m| layout.local.missing.contains(&m.records_guid) && attached(m))
        .map(|m| m.records_guid.clone())
        .collect()
}

// Only a group that lost every copy holds up the automatic decision.
pub(super) fn waits_for_whole(layout: &Layout, back: &BTreeSet<String>) -> bool {
    layout
        .lost_together()
        .any(|group| group.iter().any(|g| !back.contains(*g)))
}

// Overlapping groups must be checked together. A separate complete group
// need not wait for a disk that holds none of its files.
fn waiting_for_group<'a>(layout: &'a Layout, back: &BTreeSet<String>) -> BTreeSet<&'a str> {
    let mut groups: Vec<_> = layout.lost_together().collect();
    // Even when a survivor stayed, comparing a Parity return opens every
    // tier. Defer just its returning members and any overlapping groups.
    for set in &layout.parity_sets {
        if !layout.home_given_up(&set.fs_uuid) {
            groups.push(
                layout
                    .local
                    .missing
                    .iter()
                    .filter(|g| set.has_member(g))
                    .map(String::as_str)
                    .collect(),
            );
        }
    }
    let mut waiting = BTreeSet::new();
    loop {
        let before = waiting.len();
        for group in &groups {
            if group
                .iter()
                .any(|g| !back.contains(*g) || waiting.contains(g))
            {
                waiting.extend(group.iter().copied());
            }
        }
        if waiting.len() == before {
            return waiting;
        }
    }
}

// A returned member outside the verdicts requested can still supply an
// array header. Verify the entire set we will open before releasing homes.
fn comparison_members<'a>(
    layout: &'a Layout,
    back: &BTreeSet<String>,
    verify: impl FnOnce(&[&'a Member]) -> Result<()>,
) -> Result<(BTreeSet<String>, Vec<&'a Member>)> {
    let absent: BTreeSet<String> = layout.local.missing.difference(back).cloned().collect();
    let present: Vec<_> = layout
        .members
        .iter()
        .filter(|m| !absent.contains(&m.records_guid))
        .collect();
    verify(&present)?;
    Ok((absent, present))
}

// A survivor never gets a return verdict. Count it only when the
// comparison of this very array found an offer with its headers.
fn offered(pool: &str, layout: &Layout, known: &BTreeMap<String, Returned>, home: &str) -> bool {
    let last = only_apart();
    let mut found = false;
    for m in layout
        .members
        .iter()
        .filter(|m| layout.home_stored_on(home, |g| g == m.records_guid))
    {
        let g = &m.records_guid;
        if !attached(m) {
            return false;
        }
        if layout.local.missing.contains(g) {
            let Some(homes) = last.get(&(pool.to_owned(), g.clone())) else {
                return false;
            };
            if known.get(g) != Some(&Returned::Different) {
                return false;
            }
            // One offer covers every header. Another member may have
            // failed its ordinary copy comparison before reaching Parity.
            found |= homes.contains(home);
        }
    }
    found
}

// A verdict about another volume on this disk cannot put the only copy
// in doubt. A cache can hold newer saves unless its history rules that out.
fn single_origin(layout: &Layout, area: &super::records::Area) -> bool {
    area.legs.len() == 1
        && layout
            .caches(&area.fs_uuid)
            .all(|c| c.exclusively_write_through())
}

fn undecided(layout: &Layout, known: &BTreeMap<String, Returned>, home: &str) -> bool {
    if layout
        .areas
        .iter()
        .any(|a| a.fs_uuid == home && single_origin(layout, a))
    {
        return false;
    }
    let mut members = layout
        .members
        .iter()
        .filter(|m| layout.home_stored_on(home, |g| g == m.records_guid))
        .peekable();
    members.peek().is_some()
        && members.all(|m| known.get(&m.records_guid) == Some(&Returned::Different) && attached(m))
}

/// The homes in which this disk is older. Fails unless the others have
/// everything that is on it, so that its parts can be made again from them. All
/// disks are open.
fn all_newer_elsewhere(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    guid: &str,
) -> Result<BTreeSet<String>> {
    let mut older = BTreeSet::new();
    let caches =
        |c: &super::ssd_tier::CacheAttachmentRecord| c.cache_members.iter().any(|m| m == guid);
    let mut homes = layout.homes().collect::<Vec<_>>();
    homes.retain(|h| !layout.home_given_up(h) && layout.home_uses(h, |m| m == guid));
    for home in homes {
        require(
            layout.home_stored_on(home, |m| m == guid) && !layout.caches(home).any(caches),
            "an SSD cache can hold newer files",
        )?;
        if let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == home) {
            let commits = area_commits(pool, layout, a)?;
            let own = commits.get(guid).ok_or_else(|| invalid("unknown copy"))?;
            if single_origin(layout, a) {
                continue;
            }
            require(
                commits.values().all(|c| c[3] == 0),
                "pending file system log",
            )?;
            let others: BTreeSet<_> = (commits.iter())
                .filter(|(m, _)| *m != guid)
                .map(|(_, commit)| commit)
                .collect();
            require(others.len() == 1, "copies of different age")?;
            if others.contains(own) {
                continue;
            }
            require(
                others.iter().all(|c| c[0] > own[0]),
                "copies of different age",
            )?;
        } else if let Some(set) = layout.parity_sets.iter().find(|s| s.fs_uuid == home) {
            match parity::rebuild::overdue(pool, layout, set)? {
                Some(disk) => require(disk == guid, "another disk is older")?,
                None => {
                    parity::same_age(pool, set, &layout.members)?;
                    continue;
                }
            }
        } else if let Some(fm) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == home) {
            let newest = super::ssd_tier::newest_side(pool, fm, j)?;
            require(
                newest.is_some_and(|side| !fm.side(&side).contains(guid)),
                "not known which side is newer",
            )?;
        }
        older.insert(home.to_owned());
    }
    Ok(older)
}

/// The last commit on every disk of an area. All of them have to be there.
fn area_commits(
    pool: &str,
    layout: &Layout,
    a: &super::records::Area,
) -> Result<BTreeMap<String, [u64; 5]>> {
    let mut commits = BTreeMap::new();
    for leg in &a.legs {
        let mut members = layout.members.iter();
        let m = members
            .find(|m| m.records_guid == *leg)
            .ok_or_else(|| invalid("a disk of the folder is missing"))?;
        let commit = commit_of(&activation::lv_path(pool, m, &a.fs_uuid), a, leg)?;
        commits.insert(leg.clone(), commit);
    }
    Ok(commits)
}

/// Compare the disks that came back with those that stayed.
#[allow(clippy::too_many_arguments)]
fn unchanged(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    area: &str,
    guid: &str,
    back: &BTreeSet<String>,
    absent: &BTreeSet<String>,
    changing: bool,
) -> Result<()> {
    if let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == area) {
        // The disks of a cache are compared whenever it is assembled.
        if !a.legs.iter().any(|leg| leg == guid) {
            return Ok(());
        }
        let mut stayed = BTreeSet::new();
        let mut returned = BTreeSet::new();
        let mut newest = 0;
        let mut own = None;
        for m in layout
            .members
            .iter()
            .filter(|m| a.legs.contains(&m.records_guid) && !absent.contains(&m.records_guid))
        {
            let dev = activation::lv_path(pool, m, area);
            if !Path::new(&dev).try_exists().map_err(unavailable)? {
                return Err(unavailable("a disk of the folder is not open"));
            }
            let commit = commit_of(&dev, a, &m.records_guid)?;
            newest = newest.max(commit[0]);
            if m.records_guid == guid {
                own = Some(commit);
            }
            if back.contains(&m.records_guid) {
                returned.insert(commit);
            } else {
                stayed.insert(commit);
            }
        }
        let own = own.ok_or_else(|| unavailable("returned disk without its volume"))?;
        if stayed.is_empty() {
            if a.legs.iter().any(|leg| absent.contains(leg)) {
                return Err(unavailable("another disk could hold newer files"));
            }
            // All of them were gone together. That is no different from a
            // power cut, and their open epoch is verified before any write.
            return require(newest - own[0] <= 1, "an older copy came back");
        }
        // With more disks gone than it can miss, Btrfs still finishes the commit
        // it was writing. Those that stayed hold all of it, and a check gives
        // the others their copies.
        if !changing
            && !a.legs.iter().any(|leg| absent.contains(leg))
            && !layout.home_readable(area, |m| back.contains(m))
            && returned.len() == 1
            && stayed.len() == 1
            && stayed.iter().all(|commit| commit[0] == own[0] + 1)
        {
            return super::damage::report_unproven(j, pool, area);
        }
        stayed.insert(own);
        return require(stayed.len() == 1 && own[3] == 0, "copies of different age");
    }
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        let whole = set;
        let mut set = whole.clone();
        // The same goes for the disks of its cache.
        let tiers = set.extra_tiers.iter().flat_map(|t| &t.members);
        if !set
            .members
            .iter()
            .chain(tiers)
            .any(|m| m.member_guid == guid)
        {
            return Ok(());
        }
        // Nothing was saved there since the others were all found current.
        if layout.filling(area) {
            return Ok(());
        }
        // One that is older must not speak against another that is current.
        let stayed = set.members.iter().any(|m| {
            !m.absent.0 && !back.contains(&m.member_guid) && !absent.contains(&m.member_guid)
        });
        let tiers = set.extra_tiers.iter_mut().flat_map(|t| &mut t.members);
        for m in set.members.iter_mut().chain(tiers) {
            m.absent.0 |= stayed && m.member_guid != guid && back.contains(&m.member_guid);
        }
        return parity::same_age(pool, &set, &layout.members).or_else(|e| {
            if e.0 == "storage-state-unavailable"
                || whole
                    .groups()
                    .any(|(_, members)| members.iter().any(|m| absent.contains(&m.member_guid)))
            {
                return Err(e);
            }
            let out = parity::dropped_out(j, pool, whole, &layout.members, changing)?;
            require(!out.contains(guid), "it dropped out before the others")
        });
    }
    // The two sides of a Fast mirror are compared whenever it is assembled.
    Ok(())
}

const SPARES_SHOWN: i64 = 7 * 24 * 3600;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpareGone {
    at: i64,
    name: String,
    by_id: String,
}

fn spares_path(pool: &str) -> String {
    format!("pools/{pool}/spares-gone")
}

/// Disks without files that went missing lately and are still away.
pub(super) fn spares_gone(j: &Journal, pool: &str) -> Result<Vec<String>> {
    let path = spares_path(pool);
    if !j.exists(&path)? {
        return Ok(vec![]);
    }
    let gone: Vec<SpareGone> = j.single(&path)?;
    let now = crate::storage::now();
    Ok(gone
        .into_iter()
        .filter(|d| now - d.at < SPARES_SHOWN && crate::storage::silent::gone(&d.by_id))
        .map(|d| d.name)
        .collect())
}

pub(super) fn missing_spare(layout: &Layout) -> Option<&str> {
    let missing = &layout.local.missing;
    let disk = missing.first()?;
    (missing.len() == 1 && !super::topology::member_in_use(layout, disk)).then_some(disk)
}

/// Retiring a disk changes the entire pool. Wait only when none of its
/// slices could resume saving as a result of that decision.
pub(super) fn dual_only(layout: &Layout) -> Option<&str> {
    let missing = &layout.local.missing;
    let disk = missing.first()?;
    if missing.len() != 1
        || layout
            .cache_attachments
            .iter()
            .any(|c| c.cache_members.contains(disk))
        || layout.areas.iter().any(|a| a.legs.contains(disk))
        || layout
            .fast_mirrors
            .iter()
            .any(|m| m.hdd_side.contains(disk) || m.ssd_side.contains(disk))
    {
        return None;
    }
    let mut used = false;
    for set in layout.parity_sets.iter().filter(|s| s.has_member(disk)) {
        if !set.dual()
            || set.state != super::records::ParitySetState::Ready
            || !set.extra_tiers.is_empty()
            || layout.caches(&set.fs_uuid).next().is_some()
            || set.members.iter().any(|m| {
                m.absent.0
                    || layout
                        .retired
                        .iter()
                        .any(|r| r.records_guid == m.member_guid)
            })
            || layout.local.damaged.contains(&set.fs_uuid)
        {
            return None;
        }
        used = true;
    }
    used.then_some(disk)
}

fn single_and_mirrors<'a>(layout: &Layout, missing: &'a BTreeSet<String>) -> Option<&'a str> {
    let disk = missing.first()?;
    if missing.len() != 1 || !layout.retired.is_empty() {
        return None;
    }
    let mut single = false;
    let mut mirror = false;
    for home in layout
        .homes()
        .filter(|h| layout.home_uses(h, |m| m == disk))
    {
        let a = layout.areas.iter().find(|a| a.fs_uuid == home)?;
        if layout.caches(home).next().is_some() || layout.local.damaged.contains(home) {
            return None;
        }
        if a.legs.len() == 1 {
            single = true;
        } else if layout.home_readable(home, |m| m == disk) {
            mirror = true;
        } else {
            return None;
        }
    }
    (single && mirror).then_some(disk)
}

impl Store {
    /// Homes can go on without a member as long as nothing else is unsettled.
    pub(super) fn survivable(&self, pool: &str, h: &super::store::History) -> Result<bool> {
        Ok(!self.journal.rescue
            && !h.destroyed
            && h.settled()
            && h.head.is_some()
            && self.pending_job(pool)?.is_none()
            && super::cache_replace::pending(self, pool)?.is_none()
            && parity::reshape::pending_job(&self.journal, pool)?.is_none())
    }

    pub(super) fn waits_for_owner(&self, pool: &str) -> Result<bool> {
        let head: Option<super::store::Decision> =
            self.journal.single(&super::store::head(pool))?;
        let Some(head) = head else { return Ok(false) };
        Ok(!head.required.iter().any(attached)
            || crypto::status(&self.journal, pool, &head.required)?["locked"] == true)
    }

    pub(super) fn member_gone(&self, pool: &str) -> Result<bool> {
        Ok(!self.members_gone(pool)?.is_empty())
    }

    pub(super) fn members_gone(&self, pool: &str) -> Result<BTreeSet<String>> {
        let head: Option<super::store::Decision> =
            self.journal.single(&super::store::head(pool))?;
        let required = head.map(|h| h.required).unwrap_or_default();
        let gone: BTreeSet<String> = required
            .iter()
            .filter(|m| !attached(m))
            .map(|m| m.records_guid.clone())
            .collect();
        Ok(if gone.len() < required.len() {
            gone
        } else {
            BTreeSet::new()
        })
    }

    pub(super) fn member_left(&self, pool: &str) -> Result<bool> {
        static GONE: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
        let gone = self.members_gone(pool)?;
        let mut known = GONE.lock().unwrap_or_else(|e| e.into_inner());
        let before = known.insert(pool.to_owned(), gone.clone());
        Ok(!gone.is_subset(&before.unwrap_or_default()))
    }

    /// The name this pool had when a disk was last given up.
    pub(super) fn known_name(&self, pool: &str) -> Option<String> {
        self.journal.single(&name_path(pool)).ok()
    }

    /// The recorded layout as read from the members that are there. None if no
    /// member is missing.
    pub(super) fn without_missing(&self, pool: &str) -> Result<Option<(Revision, Box<Layout>)>> {
        let h = self.history(pool)?;
        if !self.survivable(pool, &h)? {
            return Ok(None);
        }
        let Some(head) = &h.head else {
            return Ok(None);
        };
        let mut missing = incident(&self.journal, pool)?;
        missing.retain(|g| head.required.iter().any(|m| m.records_guid == *g));
        let failed = failing::left(&self.journal, pool)?;
        let absent: BTreeSet<String> = head
            .required
            .iter()
            .filter(|m| !attached(m) || failed.contains(&m.records_guid))
            .map(|m| m.records_guid.clone())
            .collect();
        if missing.is_empty() && absent.is_empty() {
            return Ok(None);
        }
        if !absent.is_subset(&missing) {
            self.journal.decide(|| {
                let gone = |m: &&Member| !attached(m) || failed.contains(&m.records_guid);
                let now = head.required.iter().filter(gone);
                let now = now.map(|m| m.records_guid.clone()).collect();
                record(&self.journal, pool, &now)
            })?;
        }
        missing.extend(absent);
        activation::check_inventory(&head.required)?;
        activation::check_inventory(&head.retired)?;
        // If no disk stayed, those that are back still say what they hold.
        let stayed = head
            .required
            .iter()
            .any(|m| !missing.contains(&m.records_guid));
        let there = head.required.iter().filter(|m| {
            if stayed {
                !missing.contains(&m.records_guid)
            } else {
                attached(m)
            }
        });
        let members = self.current(&h, there, true)?;
        let (revision, mut layout) = self.resolution(pool, &members)?;
        layout.members.clone_from(&head.required);
        layout.retired.clone_from(&head.retired);
        let mirrors = &layout.fast_mirrors;
        for fm in mirrors {
            use super::ssd_tier::remember_pulled_side;
            if let Err(e) = remember_pulled_side(pool, fm, &layout.members, &missing, &self.journal)
            {
                tracing::warn!(pool, home = %fm.home_id, %e, "pulled side of a Fast mirror not recognized");
            }
        }
        let outdated = super::ssd_tier::outdated_without(pool, mirrors, &missing, &self.journal)?;
        let (mut complete, mut waiting) = (BTreeSet::new(), BTreeMap::new());
        let tip = h.tip().map_or("", |r| &r.digest);
        for ca in &layout.cache_attachments {
            use super::ssd_tier::{OneLeft, one_left};
            match one_left(pool, ca, &layout, tip, &missing, &self.journal) {
                Some(OneLeft::Recorded) => drop(complete.insert(ca.home_id.clone())),
                Some(left) => {
                    waiting.insert(ca.home_id.clone(), left == OneLeft::Closed);
                }
                None => {}
            }
        }
        layout.complete(self.local(pool, missing)?);
        layout.local.outdated = outdated;
        layout.local.cache_complete = complete;
        layout.local.cache_waiting = waiting;
        Ok(Some((revision, Box::new(layout))))
    }

    /// Nobody writes to a home while a loss it is part of is undecided.
    pub(super) fn check_home_loss(&self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        let lost = incident(&self.journal, pool)?;
        require(
            !layout.home_uses(area, |m| {
                lost.contains(m) || layout.local.missing.contains(m)
            }),
            "a disk of this storage is missing",
        )
    }

    /// Close the homes of a lost disk as long as something still holds on to it.
    pub(super) fn release_lost(&mut self, pool: &str, layout: &Layout) -> Result<()> {
        let layout = &super::disk_move::spread(self, pool, layout)?;
        for area in layout.homes().filter(|a| layout.home_degraded(a)) {
            if self.copies_newest(pool, layout, area) || self.shows_source(pool, layout, area) {
                continue;
            }
            let result: Result<()> = (|| {
                let root = writers::home_mount_path(pool, layout, area)?;
                let mut devs = writers::home_expected_backing_devs(pool, layout, area)?;
                // This read-only view replaces just the unreadable blocks.
                // Only this repair can name it. It never admits a writer.
                if let Some(view) = parity::rebuild::pending(&self.journal, pool)?
                    .and_then(|job| job.read_view(layout, area))
                    && mounted(&root, area, 5)?
                    && activation::option(&root, "ro")?
                {
                    devs.push(view);
                }
                let devs: Vec<&str> = devs.iter().map(String::as_str).collect();
                let stale = !layout.stale_volumes(pool, area).is_empty()
                    || super::damage::stopped(&root)?
                    || mounted(&root, area, 5)?
                        && !readiness::verify_mount_backing_device_in_set(&root, &devs)?;
                if !stale && !layout.home_closed(area) {
                    return Ok(());
                }
                if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                    c.close_admission()?;
                    readiness::stop_area_folders(pool, area)?;
                    readiness::detach_area_folders(layout, area)?;
                    c.retire(self)?;
                }
                if stale && let Err(e) = release(pool, layout, area) {
                    let ended = |set| parity::session::end_reads(pool, set, |m| layout.lost(m));
                    let ended = layout.parity_sets.iter().filter(|set| ended(set)).count();
                    if ended == 0 {
                        return Err(e);
                    }
                    release(pool, layout, area)?;
                }
                Ok(())
            })();
            if let Err(e) = result {
                // The rest would wait for the same disk.
                if parity::pending(&e) {
                    return Err(e);
                }
                tracing::warn!(pool, area, %e, "storage of a missing disk still in use");
            }
        }
        Ok(())
    }

    /// Whether a failed cache is still in use. No check can pass on it.
    pub(super) fn cache_has_to_go(&self, pool: &str, layout: &Layout) -> bool {
        layout
            .cache_attachments
            .iter()
            .any(|ca| super::ssd_tier::has_to_go(pool, ca, layout, &self.journal))
    }

    pub(super) fn all_served(&self, pool: &str, layout: &Layout) -> Result<bool> {
        if self.cache_has_to_go(pool, layout) {
            return Ok(false);
        }
        for a in layout
            .areas
            .iter()
            .filter(|a| !layout.home_degraded(&a.fs_uuid))
        {
            if !mounted(&activation::path(pool, &a.fs_uuid), &a.fs_uuid, 5)? {
                return Ok(false);
            }
        }
        for fm in &layout.fast_mirrors {
            // One that is read first or waits for the owner is closed on purpose.
            if !layout.home_degraded(&fm.fs_uuid)
                && !super::checksums::waits(pool, Some(&fm.home_id))
                && !mounted(
                    &super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id),
                    &fm.fs_uuid,
                    5,
                )?
            {
                return Ok(false);
            }
        }
        for area in layout.homes().filter(|a| layout.home_degraded(a)) {
            if self.copies_newest(pool, layout, area) || self.shows_source(pool, layout, area) {
                continue;
            }
            let root = writers::home_mount_path(pool, layout, area)?;
            if layout.home_readable(area, |m| layout.lost(m))
                && !(mounted(&root, area, 5)?
                    && (!layout.home_closed(area) || activation::option(&root, "ro")?))
                || !layout.stale_volumes(pool, area).is_empty()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Homes the owner is about to continue without these members.
    pub(super) fn release_homes(&mut self, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
        self.journal.still()?;
        let layout = self.verified_layout(pool)?;
        let mut layout = super::disk_move::spread(self, pool, &layout)?;
        // A reviewed return keeps every member. Ordinary filesystems on
        // that disk may still be mounted degraded and read-only from the
        // comparison. Reopen them with all legs after the decision.
        if lost.is_empty()
            && let Some(back) = self.usable_again(pool)?
        {
            let homes = layout
                .homes()
                .filter(|area| layout.home_uses(area, |m| m == back))
                .collect::<Vec<_>>();
            return self.release_all(pool, &layout, &homes);
        }
        layout.local.missing.extend(lost.iter().cloned());
        let homes: Vec<&str> = layout
            .homes()
            .filter(|a| layout.home_uses(a, |m| lost.contains(m)))
            .collect();
        self.release_all(pool, &layout, &homes)
    }

    /// A pending job requires offline adjudication, including stale mappings.
    pub(super) fn release_after_loss(&mut self, pool: &str, layout: &Layout) -> Result<()> {
        let gone = self.members_gone(pool)?;
        if gone.is_empty() {
            return Ok(());
        }
        let mut layout = layout.clone();
        layout.complete(self.local(pool, gone.clone())?);
        let homes = layout.homes().collect::<Vec<_>>();
        self.release_without(pool, &layout, &homes, &gone)
    }

    /// The disk of the last loss, if no folder was stored on it yet.
    pub(super) fn lost_new_disk(&self, pool: &str) -> Result<Option<Member>> {
        let path = format!("pools/{pool}/loss-epoch");
        if !self.journal.exists(&path)? {
            return Ok(None);
        }
        let (_, lost): (String, Vec<String>) = self.journal.single(&path)?;
        let ([lost], Some(head)) = (lost.as_slice(), self.history(pool)?.head) else {
            return Ok(None);
        };
        let mut unused = (head.retired.iter()).filter(|m| head.released.contains(&m.records_guid));
        Ok(unused.find(|m| m.records_guid == *lost).cloned())
    }

    /// A server that stopped or was updated after such a loss still finds the
    /// volumes of the lost disk open, which refuses every decision.
    pub(super) fn release_leftovers(&mut self, pool: &str) -> Result<()> {
        let job = self.pending_job(pool)?;
        let Some(job) = job.filter(super::jobs::Job::native_replacement) else {
            return Ok(());
        };
        let mut layout = job.layout.clone();
        layout.local.missing.extend(self.members_gone(pool)?);
        let open = |area: &str| !layout.stale_volumes(pool, area).is_empty();
        if layout.homes().any(open) {
            self.release_after_loss(pool, &job.layout)?;
        }
        Ok(())
    }

    fn release_all(&mut self, pool: &str, layout: &Layout, homes: &[&str]) -> Result<()> {
        self.release_without(pool, layout, homes, &BTreeSet::new())
    }

    /// Nobody saves in these homes from the first step on. Those in the others
    /// need not wait for Samba. After a loss, healthy parity sets without the
    /// `lost` disks close with their proof, since one that misses another disk
    /// could not be checked again.
    fn release_without(
        &mut self,
        pool: &str,
        layout: &Layout,
        homes: &[&str],
        lost: &BTreeSet<String>,
    ) -> Result<()> {
        if homes.is_empty() {
            return Ok(());
        }
        // No refresh may share the folders again in between.
        let _changing = super::access::Changing::begin(pool)?;
        let before = (self.loss_epoch(pool)?, super::pool_busy_for_others(pool));
        let mut writers = Vec::new();
        for area in homes {
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                require(c.close_admission()?, "writer still executing")?;
                writers.push(c);
            }
        }
        self.close_folders(pool, || {
            homes
                .iter()
                .try_for_each(|area| readiness::stop_area_folders(pool, area))
        })?;
        // Another disk can be gone by now, or a job can use the homes.
        require(
            self.loss_epoch(pool)? == before.0 && (before.1 || !super::pool_busy_for_others(pool)),
            writers::CHANGED_MEANWHILE,
        )?;
        let j = &self.journal;
        let uses_lost = |set: &super::records::ParitySet| {
            lost.iter().any(|m| set.has_member(m))
                || layout.home_uses(&set.fs_uuid, |m| lost.contains(m))
        };
        for set in layout.parity_sets.iter().filter(|_| !lost.is_empty()) {
            if !uses_lost(set)
                && parity::session::healthy_open(j, pool, set)?
                && let Err(e) = parity::session::seal_healthy(j, pool, set)
            {
                tracing::warn!(pool, home = %set.home_id, %e, "parity set closed without its proof");
            }
        }
        writers.iter().for_each(|c| c.forget());
        homes
            .iter()
            .try_for_each(|area| release(pool, layout, area))
    }

    /// What keeps the pool from going on without these members.
    pub(super) fn waits_for(
        &self,
        pool: &str,
        layout: &Layout,
        lost: &BTreeSet<String>,
    ) -> Result<Option<Waits>> {
        let goes_on = |set: &_| parity::session::goes_on(&self.journal, pool, set);
        self.would_wait_for(pool, layout, lost, goes_on)
    }

    /// `goes_on` says whether the parity of a set is known to be right.
    pub(super) fn would_wait_for(
        &self,
        pool: &str,
        layout: &Layout,
        lost: &BTreeSet<String>,
        goes_on: impl Fn(&super::records::ParitySet) -> bool,
    ) -> Result<Option<Waits>> {
        let mut layout = layout.clone();
        let one_left: Vec<String> = layout.local.cache_waiting.keys().cloned().collect();
        layout.local.cache_complete.extend(one_left);
        let layout = &layout;
        let gone = |m: &str| lost.contains(m) || layout.retired.iter().any(|r| r.records_guid == m);
        let affected: Vec<&str> = layout
            .homes()
            .filter(|home| layout.home_uses(home, |m| lost.contains(m)))
            // No answer brings this one back, so the others don't wait for it.
            .filter(|home| !layout.home_given_up(home))
            .collect();
        // Nothing may be given up as long as one of them could be needed.
        let unsure = folder_names(layout, |area| {
            layout
                .caches(area)
                .any(|c| layout.local.cache_waiting.get(&c.home_id) == Some(&false))
        });
        if !unsure.is_empty() {
            return Ok(Some(Waits::OneSsd(unsure)));
        }
        let only = folder_names(layout, |area| {
            affected.contains(&area)
                && !layout.local.outdated.contains(area)
                && !layout.home_readable(area, gone)
        });
        if !only.is_empty() {
            return Ok(Some(Waits::OnlyCopy(only)));
        }
        let older = self.older_folders(pool, layout, lost)?;
        if !older.is_empty() {
            return Ok(Some(Waits::Older(older)));
        }
        let checking = |set: &super::records::ParitySet| {
            parity::session::paused(pool, &set.home_id) == Some(parity::session::Pause::Checking)
        };
        let cut_off: Vec<&str> = layout
            .parity_sets
            .iter()
            .filter(|set| affected.contains(&set.fs_uuid.as_str()) && !checking(set))
            // A lost cache takes nothing from the set itself.
            .filter(|set| layout.home_stored_on(&set.fs_uuid, |m| lost.contains(m)))
            .filter(|set| !goes_on(set))
            .map(|set| set.fs_uuid.as_str())
            .collect();
        let names = folder_names(layout, |area| cut_off.contains(&area));
        if !names.is_empty() {
            return Ok(Some(Waits::CutOff(names)));
        }
        // Going on without the SSD finishes the removal of its cache.
        let removal_ends = self.cache_detach_job(pool).is_ok_and(|job| {
            job.is_none_or(|j| {
                j.pool == pool
                    && layout.lost_only_unused_cache(&j.home_id, j.attachment_generation, lost)
            })
        });
        let ready = !super::pool_busy(pool)
            && !super::pool_held(pool)
            && !self.has_job_beside_cache_detach(pool)?
            && removal_ends
            // One that lost its new disk can only be given up, unless that has
            // the newest files.
            && self
                .fast_mirror_replacement(pool)?
                .is_none_or(|job| job.leads() != job.replacement_members.iter().any(|m| gone(m)))
            // A Fast mirror that waits for a check can still get a new disk.
            && layout.local.damaged.iter().all(|home| {
                !affected.contains(&home.as_str())
                    || layout.fast_mirrors.iter().any(|f| f.fs_uuid == *home)
                    || layout.lost_only_copies(home, lost)
                        && !layout.home_stored_on(home, |m| lost.contains(m))
            })
            && affected.iter().all(|home| layout.home_readable(home, gone))
            && cut_off.is_empty()
            && !layout.parity_sets.iter().any(checking);
        Ok((!ready).then_some(Waits::Unfinished))
    }

    /// Folders that stay closed for long after the pool goes on, because a disk
    /// that is back missed saves to them and still can't be left out.
    pub(super) fn filled_again(&self, pool: &str, lost: &BTreeSet<String>) -> Result<Vec<String>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(vec![]);
        };
        let known = self.returned(pool)?;
        let late: Vec<&String> = (layout.local.missing.iter())
            .filter(|m| !lost.contains(*m) && known.get(*m) == Some(&Returned::Different))
            .collect();
        let mut areas: BTreeSet<String> = (layout.parity_sets.iter())
            .filter(|set| late.iter().any(|m| set.has_member(m)))
            .map(|set| set.fs_uuid.clone())
            .collect();
        for m in late {
            if let Some(homes) = self.older_now(pool, m)? {
                areas = homes;
                areas.retain(|home| !layout.fast_mirrors.iter().any(|f| f.fs_uuid == *home));
            }
        }
        Ok(folder_names(&layout, |area| areas.contains(area)))
    }

    pub(super) fn older_now(&self, pool: &str, disk: &str) -> Result<Option<BTreeSet<String>>> {
        let Some(epoch) = self.loss_epoch(pool)? else {
            return Ok(None);
        };
        if stopped(&self.journal, pool)?.contains(disk)
            || failing::left(&self.journal, pool)?.contains(disk)
        {
            return Ok(None);
        }
        Ok(only_older()
            .get(&(pool.to_owned(), disk.to_owned()))
            .filter(|(loss, _)| *loss == epoch)
            .map(|(_, homes)| homes.clone()))
    }

    // Check a returning disk once per connection, before offering it. Do not
    // leave its volumes in the way of a read-only mount on the other side.
    fn mirror_back(&self, pool: &str, layout: &Layout, m: &Member) -> Result<bool> {
        let disk = &m.records_guid;
        if !failing::on_record(&self.journal, pool)?
            .get(disk)
            .is_some_and(BTreeSet::is_empty)
        {
            return Ok(false);
        }
        let mut found = false;
        for fm in &layout.fast_mirrors {
            let Some(side) = ["ssd", "hdd"]
                .into_iter()
                .find(|s| fm.side(s).contains(disk))
            else {
                continue;
            };
            if fm.side(side).len() != 1
                || fm.saves_on.is_some()
                || fm.first_pass.is_some()
                || super::ssd_tier::newest_side(pool, fm, &self.journal)?.is_some()
            {
                return Ok(false);
            }
            open_volumes(&self.journal, pool, m, Some((layout, &[&fm.fs_uuid])))?;
            let result = super::ssd_tier::header_error(pool, fm, side, &layout.members);
            for dev in volumes(pool, layout, m, &fm.fs_uuid, true) {
                lvm_on(m, "lvchange", &["-an", &dev])?;
            }
            require(!result?, "the disk header is still unreadable")?;
            found = true;
        }
        Ok(found)
    }

    /// The disk the owner can take back if nothing else keeps the pool waiting.
    pub(super) fn usable_again(&self, pool: &str) -> Result<Option<String>> {
        let missing = incident(&self.journal, pool)?;
        let [m] = &missing.iter().collect::<Vec<_>>()[..] else {
            return Ok(None);
        };
        let known = self.older_now(pool, m)?.is_some()
            || losses().get(pool).and_then(|l| l.readable.as_ref()) == Some(*m);
        Ok((known
            && self.returned(pool)?.get(*m) == Some(&Returned::Different)
            && !self.has_other_job(pool)?)
        .then(|| (*m).clone()))
    }

    /// Whether the owner can have disks brought together that disconnected one
    /// after the other, so that every folder can be read again.
    pub(super) fn apart(&self, pool: &str) -> Result<bool> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(!self.stopped_apart(pool)?.is_empty());
        };
        let known = self.returned(pool)?;
        let unclear = self.undecided(pool, &layout, &known)?;
        if unclear.is_empty() || self.has_other_job(pool)? {
            return Ok(false);
        }
        Ok(unclear
            .iter()
            .all(|home| offered(pool, &layout, &known, home)))
    }

    /// The folders whose disks stopped one after the other while all of them
    /// stayed connected.
    pub(super) fn stopped_apart(&self, pool: &str) -> Result<Vec<String>> {
        let homes = STOPPED_APART
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !homes.iter().any(|(p, _)| p == pool)
            || !incident(&self.journal, pool)?.is_empty()
            || self.has_other_job(pool)?
        {
            return Ok(vec![]);
        }
        let layout = self.verified_layout(pool)?;
        Ok(folder_names(&layout, |area| {
            homes.contains(&(pool.to_owned(), area.to_owned()))
        }))
    }

    pub(super) fn reunion_offers(&self, pool: &str) -> Result<BTreeMap<String, String>> {
        let mut offers = BTreeMap::new();
        let layout = match self.without_missing(pool)? {
            Some((_, layout)) => layout,
            None => self.verified_layout(pool)?,
        };
        let known = self.returned(pool)?;
        let stopped = STOPPED_APART
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for home in &layout.parity_sets {
            let area = &home.fs_uuid;
            let shown = if layout.local.missing.is_empty() {
                stopped.contains(&(pool.to_owned(), area.clone()))
            } else {
                offered(pool, &layout, &known, area)
            };
            if shown && !layout.home_given_up(area) {
                let seen = parity::together::offer(&self.journal, pool, &home.home_id)?;
                offers.insert(home.home_id.clone(), seen);
            }
        }
        require(!offers.is_empty(), "reviewed disks changed")?;
        Ok(offers)
    }

    pub(super) fn agree_to_bring_together(
        &self,
        pool: &str,
        offers: BTreeMap<String, String>,
    ) -> Result<()> {
        for (home, seen) in offers {
            parity::together::agree(&self.journal, pool, &home, &seen)?;
        }
        writers::settled((pool.to_owned(), "without".to_owned()), false);
        // All of them are compared again.
        losses().entry(pool.to_owned()).or_default().compared = false;
        writers::settled((pool.to_owned(), "returned".to_owned()), false);
        Ok(())
    }

    /// Lost disks that may hold newer files of this home. The record of a Fast
    /// mirror's newest side settles that.
    pub(super) fn unproven(
        &self,
        pool: &str,
        layout: &Layout,
        home: &str,
        lost: &BTreeSet<String>,
    ) -> Result<Vec<String>> {
        let newer = layout.unproven(home, lost);
        let fm = layout.fast_mirrors.iter().find(|fm| fm.fs_uuid == home);
        if let (false, Some(fm)) = (newer.is_empty(), fm)
            && let Some(newest) = super::ssd_tier::newest_side(pool, fm, &self.journal)?
            && fm.side(&newest).is_disjoint(lost)
        {
            return Ok(vec![]);
        }
        Ok(newer)
    }

    fn older_folders(
        &self,
        pool: &str,
        layout: &Layout,
        lost: &BTreeSet<String>,
    ) -> Result<Vec<String>> {
        let members = layout.members.iter();
        let stay: Vec<Member> = members
            .filter(|m| !lost.contains(&m.records_guid))
            .cloned()
            .collect();
        let mut areas = BTreeSet::new();
        for home in layout.homes().filter(|h| !layout.home_given_up(h)) {
            if !self.unproven(pool, layout, home, lost)?.is_empty() {
                areas.insert(home);
            }
        }
        for fm in &layout.fast_mirrors {
            if super::ssd_tier::older_copy_without(pool, fm, &stay, &self.journal)?.is_some() {
                areas.insert(&fm.fs_uuid);
            }
        }
        Ok(folder_names(layout, |area| areas.contains(area)))
    }

    pub(super) fn withdraw_home(&mut self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
            require(c.close_admission()?, "writer still executing")?;
            readiness::stop_area_folders(pool, area)?;
            readiness::detach_area_folders(layout, area)?;
            return c.retire(self);
        }
        readiness::stop_area_folders(pool, area)?;
        readiness::detach_area_folders(layout, area)
    }

    pub(super) fn waiting(&self, pool: &str) -> Result<Option<Waits>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(None);
        };
        let known = self.returned(pool)?;
        let undecided = self.undecided(pool, &layout, &known)?;
        let unclear = folder_names(&layout, |home| undecided.contains(home));
        if !unclear.is_empty() {
            return Ok(Some(Waits::Unclear(unclear)));
        }
        let lost = self.set_aside(pool)?;
        if lost.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            self.waits_for(pool, &layout, &lost)?
                .unwrap_or(Waits::Pause),
        ))
    }

    pub(super) fn waits_for_return(&self, pool: &str, layout: &Layout) -> Result<bool> {
        let Some(disk) = missing_spare(layout).or_else(|| dual_only(layout)) else {
            return Ok(false);
        };
        self.can_reuse(pool, disk)
    }

    fn can_reuse(&self, pool: &str, disk: &str) -> Result<bool> {
        let path = format!("pools/{pool}/failed-disks");
        if self.journal.exists(&path)? {
            let left: BTreeMap<String, BTreeSet<String>> = self.journal.single(&path)?;
            if left.contains_key(disk) {
                return Ok(false);
            }
        }
        Ok(!stopped(&self.journal, pool)?.contains(disk)
            && !self.unreliable(pool)?.contains(disk)
            && self.returned(pool)?.get(disk) != Some(&Returned::Unreliable)
            && !self.has_active_job(pool)?
            && !crypto::changing(&self.journal, pool)?)
    }

    /// Fails unless the others are known to be right wherever this disk is
    /// older, and can bring it up to date without filling all of it. One that
    /// keeps missing saves is left to the owner.
    fn can_catch_up(&self, pool: &str, layout: &Layout, disk: &str) -> Result<()> {
        let older = self.older_now(pool, disk)?.unwrap_or_default();
        require(!older.is_empty(), "not known to be only older")?;
        let returns = self.returns(pool)?;
        require(
            returns.iter().filter(|(g, _)| g == disk).count() < RETURNS_PER_HOUR,
            "it keeps missing saves",
        )?;
        let sets = layout.parity_sets.iter();
        let disks = &layout.members;
        for set in sets.filter(|set| older.contains(&set.fs_uuid)) {
            // The comparison closed them.
            for m in disks.iter().filter(|m| m.records_guid == disk) {
                open_volumes(&self.journal, pool, m, Some((layout, &[&set.fs_uuid])))?;
            }
            require(
                parity::rebuild::safe_to_refill(&self.journal, pool, set),
                "the other disks are not known to be right",
            )?;
            parity::rebuild::can_rejoin(pool, layout, set, disk)?;
        }
        Ok(())
    }

    /// When disks of this pool came back during the last hour.
    fn returns(&self, pool: &str) -> Result<Vec<(String, i64)>> {
        let path = returns_path(pool);
        let mut returns: Vec<(String, i64)> = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            Vec::new()
        };
        let now = crate::storage::now();
        returns.retain(|(_, at)| (now - HOUR..=now).contains(at));
        Ok(returns)
    }

    /// The comparison has closed these homes. Recheck the membership on
    /// every disk before using the same decision as “Use disk again”.
    fn catch_up(&mut self, pool: &str, layout: &Layout, disk: &str) -> Result<()> {
        let history = self.history(pool)?;
        let disks = self.current(&history, layout.members.iter(), true)?;
        let (base, next) = self.resolution(pool, &disks)?;
        drop(disks);
        require(next.members == layout.members, "pool membership changed")?;
        // compare closed the logical volumes. decide_without reopens them
        // and checks overdue again before scheduling any rebuild.
        let epoch = self
            .loss_epoch(pool)?
            .ok_or_else(|| unavailable("loss not recorded"))?;
        require(
            self.older_now(pool, disk)?
                .is_some_and(|homes| !homes.is_empty()),
            "no older copy",
        )?;
        require(
            incident(&self.journal, pool)? == layout.local.missing,
            "another disk is missing",
        )?;
        let digest = super::records::digest(&super::records::encode(&next)?);
        // An interrupted repair counts too.
        let mut returns = self.returns(pool)?;
        require(
            returns.iter().filter(|(g, _)| g == disk).count() < RETURNS_PER_HOUR,
            "it keeps missing saves",
        )?;
        returns.push((disk.to_owned(), crate::storage::now()));
        self.journal.replace(&returns_path(pool), &returns)?;
        self.decide_without(pool, &base, &next, &digest, Some(&epoch), false)?;
        Ok(())
    }

    /// Once disks have been missing for a while, go on without them wherever
    /// every file is still there. Nobody has to confirm that.
    pub(super) fn go_on(&mut self, pool: &str) -> Result<()> {
        failing::settle(&self.journal, pool)?;
        let h = self.history(pool)?;
        let Some((_, layout)) = self.without_missing(pool)? else {
            if self.survivable(pool, &h)? {
                // The server can stop between a decision and this note of it.
                let lost = incident(&self.journal, pool)?;
                if let Some(epoch) = self.loss_epoch(pool)?
                    && let Some(head) = &h.head
                    && !head.required.iter().any(|m| lost.contains(&m.records_guid))
                {
                    self.acknowledge_loss(pool, &epoch)?;
                }
                losses().insert(
                    pool.to_owned(),
                    Loss {
                        complete: true,
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        };
        if self.waits_for_return(pool, &layout)? {
            return Ok(());
        }
        let back = returned_members(&layout);
        if waits_for_whole(&layout, &back) {
            return Ok(());
        }
        if let Some(disk) = self.usable_again(pool)?
            && !failing::left(&self.journal, pool)?.contains(&disk)
            && self.newest_copy(pool)?.is_none()
            && (single_and_mirrors(&layout, &layout.local.missing).is_none()
                || self.can_reuse(pool, &disk)?)
        {
            let key = (pool.to_owned(), "caught-up".to_owned());
            if !writers::due(&key) {
                return Ok(());
            }
            if let Err(e) = self.can_catch_up(pool, &layout, &disk) {
                tracing::warn!(pool, member = %disk, %e, "not known whether the disk can just be updated");
                writers::settled(key, true);
                return Ok(());
            }
            let done = self
                .release_homes(pool, &BTreeSet::new())
                .and_then(|()| self.catch_up(pool, &layout, &disk));
            writers::settled(key, done.is_err());
            done?;
            if let Some(mount) = self.journal.intents() {
                parity::rebuild::spawn(mount, pool)?;
            }
            tracing::info!(pool, member = %disk, "a disk that missed saves gets them from the others");
            return Ok(());
        }
        let lost = self.set_aside(pool)?;
        let failed = failing::left(&self.journal, pool)?;
        // A disk that is back but was never found to be current may hold older
        // files than one that is still away.
        if !layout.local.missing.is_subset(&lost) {
            return Ok(());
        }
        if lost.is_empty()
            || !waited(pool, &lost) && !lost.is_subset(&failed)
            || self.waits_for(pool, &layout, &lost)?.is_some()
        {
            return Ok(());
        }
        let stay: Vec<&Member> = layout
            .members
            .iter()
            .filter(|m| !lost.contains(&m.records_guid))
            .collect();
        if stay.iter().any(|m| crypto::verify_mapper(m).is_err()) {
            return Ok(());
        }
        let stopped = stopped(&self.journal, pool)?;
        let proven = |g: &String| {
            let now = stopped_now();
            let known = now.get(&(pool.to_owned(), g.clone()));
            failed.contains(g) || known.is_some_and(|s| s.proven)
        };
        let mut there = layout.members.iter().filter(|m| attached(m));
        if there.any(|m| {
            let g = &m.records_guid;
            lost.contains(g) && stopped.contains(g) && !proven(g)
        }) {
            return Ok(());
        }
        let key = (pool.to_owned(), "alone".to_owned());
        if !writers::due(&key) {
            return Ok(());
        }
        self.note_unreliable(pool, &lost)?;
        let decided = (|| {
            let disks = stay
                .iter()
                .map(|m| RecordDisk::preview((*m).clone()))
                .collect::<Result<Vec<_>>>()?;
            let (base, next) = self.resolution(pool, &disks)?;
            drop(disks);
            let epoch = self
                .loss_epoch(pool)?
                .ok_or_else(|| unavailable("loss not recorded"))?;
            self.release_homes(pool, &lost)?;
            for home in layout.homes().filter(|h| layout.lost_only_copies(h, &lost)) {
                super::damage::blame_cache(&self.journal, pool, home)?;
            }
            let digest = super::records::digest(&super::records::encode(&next)?);
            self.decide_without(pool, &base, &next, &digest, Some(&epoch), false)
        })();
        // A disk that doesn't answer can do so any moment. That is no failure
        // to try again ever later.
        if decided.as_ref().is_err_and(parity::pending) {
            writers::settled(key.clone(), false);
        }
        writers::settled(key, decided.is_err());
        decided?;
        let read_only = folder_names(&layout, |home| layout.home_waits(home));
        tracing::warn!(
            pool,
            ?lost,
            ?read_only,
            "the pool goes on without these disks"
        );
        self.note_spares(pool, &layout, &lost)?;
        Ok(())
    }

    /// The owner should hear why the pool goes on without a disk that is there.
    fn note_unreliable(&self, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
        let mut all = self.unreliable(pool)?;
        let known = self.returned(pool)?;
        let before = all.len();
        all.extend(
            known
                .into_iter()
                .filter(|(id, why)| *why == Returned::Unreliable && lost.contains(id))
                .map(|(id, _)| id),
        );
        if all.len() == before {
            return Ok(());
        }
        self.journal.replace(&unreliable_path(pool), &all)
    }

    pub(super) fn unreliable(&self, pool: &str) -> Result<BTreeSet<String>> {
        let path = unreliable_path(pool);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(BTreeSet::new())
        }
    }

    /// The pool forgets a disk that held nothing, but its owner should hear of it.
    fn note_spares(&self, pool: &str, layout: &Layout, lost: &BTreeSet<String>) -> Result<()> {
        let path = spares_path(pool);
        let mut gone: Vec<SpareGone> = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            vec![]
        };
        let now = crate::storage::now();
        gone.retain(|d| now - d.at < SPARES_SHOWN);
        for m in &layout.members {
            let id = &m.records_guid;
            if lost.contains(id) && !layout.homes().any(|h| layout.home_uses(h, |g| g == id)) {
                gone.retain(|d| d.by_id != m.disk.by_id);
                gone.push(SpareGone {
                    at: now,
                    name: format!("{} ({})", m.disk.model.trim(), m.disk.serial),
                    by_id: m.disk.by_id.clone(),
                });
            }
        }
        self.journal.replace(&path, &gone)
    }

    /// What a parity folder computes for a disk is only known to be right after
    /// a check found nothing wrong. Without that, its repair names every file
    /// that has no checksum.
    pub(super) fn note_unproven(&self, pool: &str, next: &Layout) -> Result<()> {
        let h = self.history(pool)?;
        let tip = h.tip().map_or(String::new(), |r| r.digest.clone());
        let head = h.head.ok_or_else(|| super::invalid("missing head"))?;
        for set in &next.parity_sets {
            let loses = head
                .required
                .iter()
                .any(|m| !next.members.contains(m) && set.has_member(&m.records_guid));
            if loses && !parity::session::goes_on(&self.journal, pool, set) {
                parity::rebuild::note_forced(&self.journal, pool, &set.home_id)?;
            }
        }
        let gone: BTreeSet<String> = head
            .required
            .iter()
            .filter(|m| !next.members.contains(m))
            .map(|m| m.records_guid.clone())
            .collect();
        for ca in &next.cache_attachments {
            super::ssd_tier::go_on_with_one(pool, ca, next, &tip, &gone, &self.journal)?;
        }
        for fm in &next.fast_mirrors {
            super::ssd_tier::go_on_with_side(pool, fm, &gone, &self.journal)?;
        }
        Ok(())
    }

    /// Record on every disk that stays, then in this server's own log, that the
    /// others are gone for good. Only then are their homes opened again.
    pub(super) fn decide_without(
        &mut self,
        pool: &str,
        base: &Revision,
        layout: &Layout,
        digest: &str,
        epoch: Option<&str>,
        owner: bool,
    ) -> Result<Revision> {
        if let Some(job) = self.pending_job(pool)? {
            if job.native_replacement() {
                super::expand::confirmed()?;
            }
            let keep = |id| layout.members.iter().any(|m| m.records_guid == id);
            let members = job.layout.members.iter().map(|m| m.records_guid.as_str());
            let lost: Vec<_> = members.filter(|id| !keep(*id)).collect();
            if job.lost_target(lost.into_iter()) {
                self.check_survivors_first(&job)?;
                require(
                    self.loss_epoch(pool)?.as_deref() == epoch,
                    super::go_back::CHANGED,
                )?;
                super::go_back::try_out(&self.journal, &job)?;
            }
        }
        // Disks that were all gone are not in use yet.
        for m in &layout.members {
            open_volumes(&self.journal, pool, m, None)?;
        }
        if let Some(job) = self.pending_job(pool)?
            && job.native_replacement()
            && let Some((_, target)) = job.replaced_by()
        {
            for m in job
                .layout
                .members
                .iter()
                .filter(|m| !layout.members.contains(m))
            {
                if m.records_guid != target {
                    super::topology::check_survivors(&job, layout, &m.records_guid)?;
                }
            }
        }
        if let Some(head) = self.history(pool)?.head {
            let gone = head.required.iter().filter(|m| !layout.members.contains(m));
            let gone: Vec<&str> = gone.map(|m| m.records_guid.as_str()).collect();
            let back_ids = incident(&self.journal, pool)?;
            let back = |m: &Member| back_ids.contains(&m.records_guid);
            if !owner
                && gone.is_empty()
                && let Some(disk) = single_and_mirrors(layout, &back_ids)
            {
                all_newer_elsewhere(&self.journal, pool, layout, disk)?;
            }
            let mut again = BTreeMap::<String, Vec<String>>::new();
            for set in &layout.parity_sets {
                if layout.home_given_up(&set.fs_uuid) {
                    continue;
                }
                let left_out = gone.iter().any(|m| set.has_member(m));
                if !layout.filling(&set.fs_uuid)
                    && (layout.members.iter()).any(|m| back(m) && set.has_member(&m.records_guid))
                {
                    match parity::rebuild::overdue(pool, layout, set)? {
                        Some(disk) => {
                            require(
                                owner || parity::rebuild::safe_to_refill(&self.journal, pool, set),
                                parity::rebuild::OLDER,
                            )?;
                            again.entry(disk).or_default().push(set.home_id.clone());
                        }
                        None => parity::rebuild::admit_returned(pool, layout, set, left_out)?,
                    }
                }
                if left_out && !parity::session::goes_on(&self.journal, pool, set) {
                    if let Some(mut job) = parity::reshape::pending_job(&self.journal, pool)?
                        && job.admit_swap_loss(self, pool, layout, set)?
                    {
                        continue;
                    }
                    parity::rebuild::admit_loss(pool, layout, set)?;
                }
            }
            let begun = parity::rebuild::filled_again(&self.journal, pool)?;
            let other = begun.is_none() && self.has_other_job(pool)?;
            if let Some((disk, homes)) = begun
                && layout.members.iter().any(|m| m.records_guid == disk)
                && (back_ids.contains(&disk) || !again.is_empty())
            {
                // What it had so far may be old by now.
                again.entry(disk).or_default().extend(homes);
            }
            if !again.is_empty() {
                // One disk at a time, and nothing else may change the sets.
                require(again.len() == 1 && !other, parity::rebuild::OLDER)?;
                for (disk, homes) in again {
                    for set in &layout.parity_sets {
                        if homes.contains(&set.home_id)
                            && layout.caches(&set.fs_uuid).next().is_some()
                        {
                            self.release_all(pool, layout, &[&set.fs_uuid])?;
                        }
                    }
                    parity::rebuild::fill_again(&self.journal, pool, &disk, homes, digest, owner)?;
                }
            }
        }
        // The copies on a disk that missed saves are made again from the others
        // before anybody saves there.
        let back = incident(&self.journal, pool)?;
        for a in &layout.areas {
            let there = |leg: &String| layout.members.iter().any(|m| m.records_guid == *leg);
            if !a.legs.iter().any(|leg| back.contains(leg)) || !a.legs.iter().all(there) {
                continue;
            }
            let commits = area_commits(pool, layout, a)?;
            if commits.values().collect::<BTreeSet<_>>().len() > 1 {
                super::damage::report_unproven(&self.journal, pool, &a.fs_uuid)?;
            }
            // It stopped only because too many of its disks were gone at once.
            if !layout.home_readable(&a.fs_uuid, |m| back.contains(m))
                && super::damage::file_system_errors(&self.journal, pool)?.contains(&a.fs_uuid)
            {
                super::damage::blame_loss(&self.journal, pool, &a.fs_uuid)?;
            }
        }
        // The disks that know the name can all be missing later.
        self.journal.replace(&name_path(pool), &layout.name)?;
        self.note_unproven(pool, layout)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let mut failed = failing::on_record(&self.journal, pool)?;
        let before = failed.len();
        for m in &layout.members {
            if back.contains(&m.records_guid) && failed.remove(&m.records_guid).is_some() {
                require(
                    owner && self.usable_again(pool)?.as_ref() == Some(&m.records_guid),
                    "disk is not ready to return",
                )?;
            }
        }
        let decided = self.commit_layout(
            pool,
            Some(base),
            enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate,
            digest,
            layout,
            &disks,
        )?;
        drop(disks);
        if failed.len() != before {
            self.journal.replace(&failing::path(pool), &failed)?;
        }
        for set in &layout.parity_sets {
            parity::together::forget(&self.journal, pool, &set.home_id)?;
        }
        // A set that is filled again gets its own check.
        let filled = parity::rebuild::filled_again(&self.journal, pool)?;
        let filled = filled.map_or(vec![], |(_, homes)| homes);
        for set in (layout.parity_sets.iter()).filter(|s| !filled.contains(&s.home_id)) {
            parity::session::check_when_whole(&self.journal, pool, set, |m| {
                layout.members.iter().any(|d| d.records_guid == m)
            })?;
        }
        if let Some(epoch) = epoch {
            self.acknowledge_loss(pool, epoch)?;
        }
        // Nothing is live while a job is pending.
        if self.pending_job(pool)?.is_none() {
            self.advance_live(base)?;
        }
        self.follow_decision(pool)?;
        if let Some(mut job) = parity::reshape::pending_job(&self.journal, pool)? {
            job.retry(self, pool)?;
        }
        if let Some(mut job) = parity::rebuild::current(&self.journal, pool, layout)? {
            job.retry(&self.journal, pool)?;
        }
        match self.pending_job(pool)? {
            None => drop(self.activate(pool, false)?),
            Some(job) if job.goes_back().is_some() => self.resume_linux(pool)?,
            Some(_) => {}
        }
        Ok(decided)
    }

    pub(super) fn returned(&self, pool: &str) -> Result<BTreeMap<String, Returned>> {
        let path = returned_path(pool);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(BTreeMap::new())
        }
    }

    /// Whether all missing disks are attached again and have yet to be compared
    /// with the others. A comparison that fails ends this.
    pub(super) fn comparing(&self, pool: &str) -> Result<bool> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(false);
        };
        let known = self.returned(pool)?;
        let mut missing = (layout.members.iter())
            .filter(|m| layout.local.missing.contains(&m.records_guid))
            .peekable();
        Ok(missing.peek().is_some()
            && missing.all(|m| attached(m) && !known.contains_key(&m.records_guid))
            && !writers::failed(&(pool.to_owned(), "returned".to_owned())))
    }

    fn undecided(
        &self,
        pool: &str,
        layout: &Layout,
        known: &BTreeMap<String, Returned>,
    ) -> Result<BTreeSet<String>> {
        let mut found: BTreeSet<String> = layout
            .homes()
            .filter(|home| {
                !layout.home_given_up(home)
                    && (undecided(layout, known, home) || offered(pool, layout, known, home))
            })
            .map(str::to_owned)
            .collect();
        for fm in &layout.fast_mirrors {
            if super::ssd_tier::newest_side(pool, fm, &self.journal)?.is_some() {
                found.remove(&fm.fs_uuid);
            }
        }
        Ok(found)
    }

    /// Attached disks of the open loss that nobody should go on with. One stays
    /// in if a home could not be read without it.
    pub(super) fn set_aside(&self, pool: &str) -> Result<BTreeSet<String>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(BTreeSet::new());
        };
        let known = self.returned(pool)?;
        let (mut aside, mut back): (BTreeSet<String>, Vec<&Member>) = (BTreeSet::new(), vec![]);
        for m in &layout.members {
            if layout.local.missing.contains(&m.records_guid) {
                if attached(m) {
                    back.push(m);
                } else {
                    aside.insert(m.records_guid.clone());
                }
            }
        }
        let gone = |g: &str| {
            layout.local.missing.contains(g) || layout.retired.iter().any(|r| r.records_guid == g)
        };
        // Storage without a folder is nothing to keep a disk for.
        let mut stored: BTreeSet<&str> = layout.folders.iter().map(|f| f.area.as_str()).collect();
        // No disk brings these back. Their parts stay on it all the same.
        stored.retain(|home| !layout.home_given_up(home));
        let undecided = self.undecided(pool, &layout, &known)?;
        // Older copies are the first to go.
        back.sort_by_key(|m| known.get(&m.records_guid) != Some(&Returned::Different));
        if aside.is_empty() && self.usable_again(pool)?.is_some() {
            return Ok(aside);
        }
        for m in back {
            // Which one can go is never a guess. A folder that needs none of them
            // doesn't wait for a disk that can't be compared.
            if stored.iter().any(|home| {
                layout.home_stored_on(home, |g| g == m.records_guid)
                    && (undecided.contains(*home)
                        || !known.contains_key(&m.records_guid)
                            && !layout.home_readable(home, gone))
            }) {
                continue;
            }
            aside.insert(m.records_guid.clone());
            let left = self.left_with(pool, &layout, &aside)?;
            let lost =
                |g: &str| aside.contains(g) || layout.retired.iter().any(|r| r.records_guid == g);
            let needed = stored.iter().any(|home| {
                layout.home_uses(home, |g| g == m.records_guid) && !left.home_readable(home, lost)
            });
            if needed {
                aside.remove(&m.records_guid);
            }
        }
        Ok(aside)
    }

    /// Attached disks of the open loss that stay in, with the folders that can't
    /// be read without them. One that can't be read itself counts as well.
    pub(super) fn needed(&self, pool: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(BTreeMap::new());
        };
        let aside = self.set_aside(pool)?;
        let there: BTreeSet<&str> = layout
            .members
            .iter()
            .filter(|m| attached(m))
            .map(|m| m.records_guid.as_str())
            .collect();
        let retired = |g: &str| layout.retired.iter().any(|r| r.records_guid == g);
        let mut found = BTreeMap::new();
        for g in &layout.local.missing {
            if aside.contains(g) || !there.contains(g.as_str()) {
                continue;
            }
            // Another disk that is set aside may hold a copy as well.
            let mut lost: BTreeSet<String> = aside.clone();
            lost.retain(|m| !there.contains(m.as_str()));
            lost.insert(g.clone());
            let left = self.left_with(pool, &layout, &lost)?;
            let folders = folder_names(&layout, |area| {
                layout.home_uses(area, |m| m == g)
                    && !layout.home_given_up(area)
                    && !left.home_readable(area, |m| lost.contains(m) || retired(m))
            });
            if !folders.is_empty() {
                found.insert(g.clone(), folders);
            }
        }
        Ok(found)
    }

    fn left_with(&self, pool: &str, layout: &Layout, lost: &BTreeSet<String>) -> Result<Layout> {
        let mut left = layout.clone();
        let mirrors = &layout.fast_mirrors;
        left.local.outdated =
            super::ssd_tier::outdated_without(pool, mirrors, lost, &self.journal)?;
        Ok(left)
    }

    /// Take back missing disks that are attached again and hold the same data
    /// as the others. Everything else waits for the owner.
    pub(super) fn take_back(&mut self, pool: &str) -> Result<()> {
        let Some((_, mut layout)) = self.without_missing(pool)? else {
            self.keep_stopped(pool)?;
            let path = copy_path(pool);
            if incident(&self.journal, pool)?.is_empty() && self.journal.exists(&path)? {
                self.journal.replace(&path, &None::<(String, String)>)?;
            }
            return Ok(());
        };
        // A cut after saving the job but before bypassing its cache must
        // leave this member in the comparison, not count it as filling.
        if layout.cache_attachments.iter().any(|c| {
            layout.local.filling.contains_key(&c.home_id)
                && matches!(
                    c.ownership,
                    super::ssd_tier::CacheOwnership::Attached { .. }
                )
        }) {
            parity::rebuild::forget_unbegun(&self.journal, pool, &layout.local.missing)?;
            layout.local.filling = parity::rebuild::filling(&self.journal, pool)?;
        }
        let mut known = self.returned(pool)?;
        let mut verdicts = known.clone();
        let stopped = stopped(&self.journal, pool)?;
        let back = returned_members(&layout);
        let failed = failing::left(&self.journal, pool)?;
        for disk in back.intersection(&failed) {
            verdicts.insert(disk.clone(), Returned::Different);
        }
        only_older().retain(|(p, g), _| {
            p != pool || (back.contains(g) && !failed.contains(g) && !stopped.contains(g))
        });
        only_apart().retain(|(p, g), _| p != pool || (!failed.contains(g) && !stopped.contains(g)));
        let out = back.intersection(&stopped).filter(|g| !failed.contains(*g));
        let out: BTreeSet<String> = out.cloned().collect();
        if let Some(disk) = out.first() {
            let alone = require(
                layout.local.missing.len() == 1,
                "another disk is affected as well",
            );
            if let Err(e) = alone.and_then(|()| self.went_on_without(pool, &layout, disk)) {
                if parity::pending(&e) {
                    return Err(e);
                }
                tracing::warn!(pool, disks = ?out, %e, "nothing proves that a stopped disk can go");
                return self.doubt(pool, &layout, &out);
            }
            verdicts.insert(disk.clone(), Returned::Different);
        }
        verdicts.retain(|g, _| back.contains(g));
        // A reconnected target gets fresh attempts, but a source with known
        // gaps still cannot be copied. Don't retry a disk that never left.
        for fm in &layout.fast_mirrors {
            let key = newest_key(pool, fm);
            if writers::failed(&key)
                && !writers::pointless(&key)
                && let Some(side) = super::ssd_tier::newest_side(pool, fm, &self.journal)?
                && fm
                    .side(super::ssd_tier::other_side(&side))
                    .iter()
                    .any(|g| layout.local.missing.contains(g) && !back.contains(g))
            {
                writers::settled(key, false);
            }
        }
        let now = crate::storage::now();
        let path = returns_path(pool);
        let mut returns = self.returns(pool)?;
        // Files that can't be opened without these disks need every one that is
        // current, however often it came and went.
        let gone = |g: &str| layout.local.missing.contains(g);
        let closed = (layout.folders.iter()).any(|f| !layout.home_readable(&f.area, gone));
        for guid in &back {
            if verdicts.get(guid) == Some(&Returned::Different) {
                continue;
            }
            let often = returns.iter().filter(|(g, _)| g == guid).count() >= RETURNS_PER_HOUR;
            if often && !closed {
                if verdicts.insert(guid.clone(), Returned::Unreliable) != Some(Returned::Unreliable)
                {
                    tracing::warn!(pool, member = %guid, "a disk keeps disconnecting");
                }
            } else if verdicts.get(guid) == Some(&Returned::Unreliable) {
                verdicts.remove(guid);
            }
        }
        let key = (pool.to_owned(), "returned".to_owned());
        // Comparing closes the folders, which would end a copy between them.
        let copies =
            (layout.fast_mirrors.iter()).any(|fm| self.copies_newest(pool, &layout, &fm.fs_uuid));
        let waiting = waiting_for_group(&layout, &back);
        {
            let mut losses = losses();
            let loss = losses.entry(pool.to_owned()).or_default();
            if loss.back != back {
                if layout.lost_together().next().is_some() || !failed.is_empty() {
                    loss.compared = false;
                }
                loss.readable = None;
                loss.back.clone_from(&back);
                writers::settled(key.clone(), false);
                writers::settled((pool.to_owned(), "caught-up".to_owned()), false);
            }
        }
        // A failed first read must not leave the previous process's verdict in place.
        if !back.is_empty() && !copies && !losses().entry(pool.to_owned()).or_default().compared {
            verdicts.retain(|g, why| {
                *why != Returned::Different || stopped.contains(g) || failed.contains(g)
            });
            if verdicts != known {
                self.journal.replace(&returned_path(pool), &verdicts)?;
                known.clone_from(&verdicts);
            }
            let mut readable = None;
            if back.len() == 1
                && let Some(m) = layout
                    .members
                    .iter()
                    .find(|m| back.contains(&m.records_guid) && failed.contains(&m.records_guid))
            {
                if !writers::due(&key) {
                    return Ok(());
                }
                let result = self.mirror_back(pool, &layout, m);
                writers::settled(key.clone(), result.is_err());
                if result? {
                    readable = Some(m.records_guid.clone());
                }
            }
            let mut losses = losses();
            let loss = losses.entry(pool.to_owned()).or_default();
            loss.readable = readable;
            loss.compared = true;
        }
        let mut back = back;
        back.retain(|g| !waiting.contains(g.as_str()));
        let asked: BTreeSet<String> = back
            .iter()
            .filter(|g| !copies && !verdicts.contains_key(*g))
            .cloned()
            .collect();
        let compared = !asked.is_empty() && writers::due(&key);
        let single = single_and_mirrors(&layout, &layout.local.missing);
        let automatic = compared
            && back == layout.local.missing
            && match single {
                Some(disk) => {
                    self.can_reuse(pool, disk)?
                        && returns.iter().filter(|(g, _)| g == disk).count() < RETURNS_PER_HOUR
                }
                None => self.waits_for_return(pool, &layout)?,
            };
        let reunion = layout
            .lost_together()
            .any(|group| group.iter().any(|g| asked.contains(*g)));
        let same = if !compared {
            BTreeSet::new()
        } else {
            let same = self.compare(pool, &layout, &back, &asked, &mut verdicts, automatic);
            let complete = same.as_ref().is_ok_and(|same| {
                asked
                    .iter()
                    .all(|g| same.contains(g) || verdicts.contains_key(g))
            });
            if reunion && !complete {
                writers::settled(key, true);
                return same.map(drop);
            }
            if !automatic || !complete {
                writers::settled(key.clone(), !complete);
            }
            same?
        };
        // Publish Different only after a fresh comparison and any automatic
        // reread. A failed reread must leave the disk eligible for comparison.
        if automatic
            && let Some(disk) = asked.first()
            && verdicts.get(disk) == Some(&Returned::Different)
        {
            let older = self.older_now(pool, disk)?.unwrap_or_default();
            if !older.is_empty()
                && (single.is_some()
                    || older.iter().all(|area| {
                        layout.parity_sets.iter().any(|set| {
                            set.fs_uuid == *area
                                && parity::rebuild::safe_to_refill(&self.journal, pool, set)
                        })
                    }))
            {
                let result = self.catch_up(pool, &layout, disk);
                if incident(&self.journal, pool)?.contains(disk) {
                    only_older().remove(&(pool.to_owned(), disk.clone()));
                    writers::settled(key, true);
                    return result;
                }
                writers::settled(key, false);
                return result;
            }
        }
        if automatic && (!same.is_empty() || !verdicts.is_empty()) {
            writers::settled(key, false);
        }
        if verdicts != known {
            self.journal.replace(&returned_path(pool), &verdicts)?;
        }
        if !same.is_empty() {
            returns.extend(same.iter().map(|g| (g.clone(), now)));
            self.journal.replace(&path, &returns)?;
            subtract(&self.journal, pool, &same)?;
            tracing::info!(pool, disks = same.len(), "missing disks are back unchanged");
        }
        let moved = layout.local.missing == back && self.move_newest(pool, &layout, &verdicts)?;
        if compared || moved {
            self.activate(pool, false)?;
        }
        Ok(())
    }

    /// Take back the disk that lost copies are made again from, if it went away
    /// during the copy and no other disk has anything newer. The caller starts
    /// the copy again at once, with the store still locked. Until then the loss
    /// stays on record. Otherwise the owner decides.
    pub(super) fn take_source_back(&mut self, job: &super::jobs::Job) -> Result<bool> {
        let pool = job.pool.as_str();
        let epoch = self.loss_epoch(pool)?;
        let back = incident(&self.journal, pool)?;
        let Some((_, mut layout, _)) = self.unmoved(pool)? else {
            return Ok(false);
        };
        let Some(disk) =
            (back.first()).filter(|_| job.lost_source(back.iter().map(String::as_str)))
        else {
            return Ok(false);
        };
        let doubted = [
            failing::left(&self.journal, pool)?,
            stopped(&self.journal, pool)?,
            stopped_meanwhile(&self.journal, pool)?,
            self.unreliable(pool)?,
        ];
        let mut returns = self.returns(pool)?;
        if doubted.iter().any(|all| all.contains(disk))
            || returns.iter().filter(|(g, _)| g == disk).count() >= RETURNS_PER_HOUR
        {
            return Ok(false);
        }
        let members = job.layout.members.clone();
        // A copy of the disk has the same records and the same commits.
        let same_disk = || -> Result<bool> {
            activation::check_inventory(&members)?;
            Ok((members.iter())
                .filter(|m| m.records_guid == *disk)
                .all(Member::on_recorded_disk))
        };
        if !same_disk()? {
            return Ok(false);
        }
        layout.complete(self.local(pool, back.clone())?);
        let mut verdicts = BTreeMap::new();
        if self.compare(pool, &layout, &back, &back, &mut verdicts, false)? != back {
            require(!verdicts.is_empty(), "the returned disk was not read yet")
                .map_err(unavailable)?;
            return Ok(false);
        }
        // Closing the folders gave up the store for a while.
        self.current(&self.history(pool)?, members.iter(), true)?;
        for m in &members {
            open_volumes(&self.journal, pool, m, None)?;
        }
        if !super::topology::copies_match(job, disk)? || !same_disk()? {
            return Ok(false);
        }
        require(
            self.pending_job(pool)?.as_ref() == Some(job) && self.loss_epoch(pool)? == epoch,
            "the disks changed during the check",
        )
        .map_err(unavailable)?;
        returns.push((disk.clone(), crate::storage::now()));
        self.journal.replace(&returns_path(pool), &returns)?;
        subtract(&self.journal, pool, &back)?;
        tracing::info!(pool, %disk, "the disk is back unchanged, copying from it again");
        Ok(true)
    }

    /// A stopped disk that the owner kept in the pool is one like the others.
    fn keep_stopped(&self, pool: &str) -> Result<()> {
        let mut stopped = stopped(&self.journal, pool)?;
        if stopped.is_empty() || !incident(&self.journal, pool)?.is_empty() {
            return Ok(());
        }
        let Some(head) = self.history(pool)?.head else {
            return Ok(());
        };
        let before = stopped.len();
        // One that stopped just now is not on record as lost yet.
        let now = stopped_now();
        stopped.retain(|g| {
            !head.required.iter().any(|m| m.records_guid == *g)
                || now.contains_key(&(pool.to_owned(), g.clone()))
        });
        drop(now);
        if stopped.len() == before {
            return Ok(());
        }
        self.journal.replace(&stopped_path(pool), &stopped)
    }

    /// Whether every set that used a stopped disk went on without it, or still
    /// has it like the others.
    fn went_on_without(&self, pool: &str, layout: &Layout, disk: &str) -> Result<()> {
        let key = (pool.to_owned(), disk.to_owned());
        let Some(mut state) = stopped_now().get(&key).copied() else {
            return Err(super::invalid("the server was started since then"));
        };
        let sets = layout.parity_sets.iter().filter(|s| s.has_member(disk));
        // Until a set was taken apart, another disk of it can fail as well.
        let sets: Vec<_> = sets
            .filter(|s| !layout.home_given_up(&s.fs_uuid))
            .filter(|s| !state.proven || parity::session::runs(pool, s))
            .collect();
        if sets.is_empty() && state.proven {
            return Ok(());
        }
        let proven = std::mem::take(&mut state.proven);
        stopped_now().insert(key.clone(), state);
        let mut read = || {
            sets.iter().try_fold(proven, |gone, set| {
                Ok(gone | parity::went_on_without(pool, set, disk, &mut state.unreadable)?)
            })
        };
        // md may still be writing its headers.
        let mut gone = read();
        for _ in 0..3 {
            if gone.as_ref().map_or_else(parity::pending, |gone| *gone) {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
            gone = read();
        }
        state.proven = gone.as_ref().is_ok_and(|gone| *gone);
        stopped_now().insert(key, state);
        require(gone?, "no set went on without it")
    }

    /// Stopped disks may hold what the others don't. Their sets are opened
    /// again, so that their headers tell and the owner decides.
    fn doubt(&mut self, pool: &str, layout: &Layout, disks: &BTreeSet<String>) -> Result<()> {
        self.journal.still()?;
        // Whatever fails after this, the pool doesn't go on by itself.
        let sets = layout.parity_sets.iter();
        for set in sets.filter(|s| disks.iter().any(|d| s.has_member(d))) {
            parity::session::doubt(&self.journal, pool, set)?;
        }
        let homes = layout.homes();
        let homes: Vec<&str> = homes
            .filter(|a| layout.home_uses(a, |m| disks.contains(m)))
            .collect();
        self.release_all(pool, layout, &homes)?;
        let j = &self.journal;
        let left: BTreeSet<&String> = layout.local.missing.difference(disks).collect();
        for m in &layout.members {
            if !left.contains(&m.records_guid) {
                open_volumes(j, pool, m, None)?;
            }
        }
        subtract(j, pool, disks)?;
        let mut stopped = stopped(j, pool)?;
        stopped.retain(|g| !disks.contains(g));
        stopped_now().retain(|(p, g), _| p != pool || !disks.contains(g));
        j.replace(&stopped_path(pool), &stopped)?;
        self.activate(pool, false).map(drop)
    }

    /// Disks that stopped before the others although another folder has its only
    /// copy on them, and the folders that lose their files without them.
    pub(super) fn only_copy_behind(
        &self,
        pool: &str,
    ) -> Result<Option<(BTreeSet<String>, Vec<String>)>> {
        let disks = held(pool).disks;
        if disks.is_empty() || !incident(&self.journal, pool)?.is_empty() {
            return Ok(None);
        }
        let layout = self.verified_layout(pool)?;
        let left = self.left_with(pool, &layout, &disks)?;
        let lost = |m: &str| disks.contains(m) || layout.lost(m);
        let folders = folder_names(&layout, |home| {
            layout.home_uses(home, |m| disks.contains(m)) && !left.home_readable(home, lost)
        });
        Ok((!folders.is_empty()).then_some((disks, folders)))
    }

    /// Close the healthy sets with the proof that they don't need these disks,
    /// before the owner's decision takes them out.
    pub(super) fn seal_without(&self, pool: &str, disks: &BTreeSet<String>) -> Result<()> {
        let layout = self.verified_layout(pool)?;
        let behind = left_behind(pool, &layout)?;
        for area in behind.keys() {
            let j = &self.journal;
            let asked = ask(j, pool, &layout, &behind, area, disks, &BTreeSet::new());
            require(
                seal(j, pool, &layout, &asked, &mut false),
                "A folder is still in use. Try again in a minute.",
            )?;
        }
        Ok(())
    }

    /// The newest side can be set aside for another folder on the same
    /// disk. Only show its verified read-only mount, never the copy target.
    pub(super) fn shows_source(&self, pool: &str, layout: &Layout, area: &str) -> bool {
        use super::ssd_tier as tier;
        layout.local.outdated.contains(area)
            && layout.home_held(area)
            && layout.fast_mirrors.iter().any(|fm| {
                fm.fs_uuid == area
                    && tier::live_survivor(pool, fm).is_ok_and(|side| {
                        let Some(side) = side else { return false };
                        let root = tier::fast_mirror_mount_path(pool, &fm.home_id);
                        tier::newest_side(pool, fm, &self.journal)
                            .is_ok_and(|s| s.as_deref() == Some(side))
                            && self.copy_agreed(pool, fm, side).unwrap_or(false)
                            && fm.side(side).iter().all(|g| {
                                layout
                                    .members
                                    .iter()
                                    .any(|m| m.records_guid == *g && attached(m))
                            })
                            && mounted(&root, area, 5).unwrap_or(false)
                            && activation::option(&root, "ro").unwrap_or(false)
                    })
            })
    }

    /// Whether md has both sides of this home for such a copy. It would end if
    /// the home was closed. That is right only once a disk is gone.
    pub(super) fn copies_newest(&self, pool: &str, layout: &Layout, area: &str) -> bool {
        use super::ssd_tier::{NewestCopy, newest_copy, newest_side};
        let gone = |m: &Member| layout.local.missing.contains(&m.records_guid) && !attached(m);
        !layout.members.iter().any(gone)
            && (layout.fast_mirrors.iter()).any(|fm| {
                // Without consent it is what the lost disks left behind.
                let agreed = || {
                    newest_side(pool, fm, &self.journal).is_ok_and(|side| {
                        side.is_some_and(|side| self.copy_agreed(pool, fm, &side).unwrap_or(false))
                    })
                };
                fm.fs_uuid == area
                    && newest_copy(pool, fm, &self.journal).is_ok_and(|c| c != NewestCopy::No)
                    && agreed()
            })
    }

    /// Fast mirrors that have to be the same on both sides before the pool can
    /// go on without the disk of one of them. All disks are back.
    fn sides_to_leave<'a>(
        &self,
        pool: &str,
        layout: &'a Layout,
        known: &BTreeMap<String, Returned>,
    ) -> Result<Vec<(&'a super::ssd_tier::FastMirrorRecord, &'static str)>> {
        let mut different: BTreeSet<String> = known.keys().cloned().collect();
        // A connected disk with unreadable headers is still missing. Trying
        // to copy to it would close the read-only view on the other side.
        let failed = failing::left(&self.journal, pool)?;
        different.retain(|g| known[g] == Returned::Different && !failed.contains(g));
        // A Parity folder can't take a disk back that it went on without.
        let mut outrun = different.clone();
        outrun.retain(|g| layout.parity_sets.iter().any(|s| s.has_member(g)));
        let mut found = Vec::new();
        // The pool already went on without one side. Nothing can be copied to it.
        let retired = |fm: &super::ssd_tier::FastMirrorRecord| {
            let mut gone = layout.retired.iter().map(|m| &m.records_guid);
            gone.any(|g| fm.side("ssd").contains(g) || fm.side("hdd").contains(g))
        };
        for fm in &layout.fast_mirrors {
            if retired(fm) {
                writers::settled(newest_key(pool, fm), false);
                continue;
            }
            use super::ssd_tier::side_to_leave;
            match side_to_leave(pool, fm, &outrun, &different, &self.journal)? {
                Some(side) => found.push((fm, side)),
                None => writers::settled(newest_key(pool, fm), false),
            }
        }
        Ok(found)
    }

    /// The mirror to copy first. Until both sides are the same, no decision
    /// about the disks can work.
    pub(super) fn newest_copy(&self, pool: &str) -> Result<Option<serde_json::Value>> {
        use super::ssd_tier;
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(None);
        };
        let mut members = layout.members.iter();
        if members.any(|m| layout.local.missing.contains(&m.records_guid) && !attached(m)) {
            return Ok(None);
        }
        let moves = self.sides_to_leave(pool, &layout, &self.returned(pool)?)?;
        let Some((fm, from)) = moves.first() else {
            return Ok(None);
        };
        let folders = folder_names(&layout, |area| fm.fs_uuid == area);
        let hopeless = writers::hopeless(&newest_key(pool, fm));
        if ssd_tier::newest_side(pool, fm, &self.journal)?.is_none() {
            return Ok((!hopeless)
                .then(|| serde_json::json!({"for":"older","folders":folders,"comparing":true})));
        }
        let state = if !self.copy_agreed(pool, fm, from)? {
            "ask"
        } else if writers::pointless(&newest_key(pool, fm)) {
            "damaged"
        } else if hopeless {
            "failed"
        } else {
            "runs"
        };
        Ok(Some(
            serde_json::json!({"for":"copy","state":state,"from":from,
            "folders":folders,
            "percent":ssd_tier::newest_copy_percent(pool, fm)}),
        ))
    }

    /// Lets the copy of the newest files start. The older ones on the other
    /// side are given up with it.
    pub(super) fn agree_to_copy(&self, pool: &str) -> Result<()> {
        if let Some((_, layout)) = self.without_missing(pool)?
            && let moves = self.sides_to_leave(pool, &layout, &self.returned(pool)?)?
            && let Some((fm, from)) = moves.first()
        {
            require(
                super::ssd_tier::newest_side(pool, fm, &self.journal)?.is_some(),
                "the disks of this pool are still being checked",
            )?;
            parity::rebuild::forget_unbegun(&self.journal, pool, &incident(&self.journal, pool)?)?;
            self.journal
                .replace(&copy_path(pool), &Some((&fm.md_uuid, from)))?;
            writers::settled(newest_key(pool, fm), false);
        }
        Ok(())
    }

    pub(super) fn copy_agreed(
        &self,
        pool: &str,
        fm: &super::ssd_tier::FastMirrorRecord,
        from: &str,
    ) -> Result<bool> {
        let path = copy_path(pool);
        Ok(self.journal.exists(&path)?
            && self.journal.single::<Option<(String, String)>>(&path)?
                == Some((fm.md_uuid.clone(), from.to_owned())))
    }

    fn move_newest(
        &mut self,
        pool: &str,
        layout: &Layout,
        verdicts: &BTreeMap<String, Returned>,
    ) -> Result<bool> {
        use super::ssd_tier::{self, NewestCopy};
        let Some((fm, side)) = self
            .sides_to_leave(pool, layout, verdicts)?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        let key = newest_key(pool, fm);
        let state = ssd_tier::newest_copy(pool, fm, &self.journal)?;
        let known = ssd_tier::newest_side(pool, fm, &self.journal)?.is_some();
        // After the last attempt the files stay readable where they are.
        if state == NewestCopy::Runs
            || known && !self.copy_agreed(pool, fm, side)?
            || writers::hopeless(&key)
        {
            return Ok(false);
        }
        if state == NewestCopy::Failed {
            self.journal.still()?;
            tracing::warn!(pool, home = %fm.home_id, "the copy of the newest files of a Fast mirror failed");
            writers::settled(key.clone(), true);
            if let Err(e) = ssd_tier::drop_newest_copy(pool, fm, side) {
                tracing::warn!(pool, home = %fm.home_id, %e, "its new side was not taken out");
            }
            return Ok(false);
        }
        if state != NewestCopy::Done && !writers::due(&key) {
            return Ok(false);
        }
        self.journal.still()?;
        let members = &layout.members;
        // A failed target has left md. Keep readers on the verified source
        // while retrying. First admission and final cutover still close it.
        let mut sides = members.iter().filter(|m| {
            fm.ssd_side.contains(&m.records_guid) || fm.hdd_side.contains(&m.records_guid)
        });
        let result = if state == NewestCopy::No
            && known
            && writers::failed(&key)
            && self.shows_source(pool, layout, &fm.fs_uuid)
            && writers::cohort::Cohort::lookup_home(pool, &fm.fs_uuid).is_none()
        {
            // Both backing volumes are already active. A vgchange here
            // also brings back stale volumes of unrelated folders, forcing
            // their withdrawal on the next check.
            sides
                .try_for_each(|m| provision::report(pool, m).map(drop))
                .and_then(|()| ssd_tier::reset_copy_target(pool, fm, side, members))
        } else {
            self.release_all(pool, layout, &[&fm.fs_uuid])
                .and_then(|()| {
                    sides.try_for_each(|m| {
                        open_volumes(&self.journal, pool, m, Some((layout, &[&fm.fs_uuid])))
                    })
                })
        };
        let result = result.and_then(|()| {
            if !known {
                ssd_tier::find_newest(pool, fm, side, members, &self.journal).map(|()| true)
            } else if state == NewestCopy::Done {
                ssd_tier::end_newest_copy(pool, fm, side, members, &self.journal).map(|()| true)
            } else {
                ssd_tier::copy_newest(pool, fm, side, members, &self.journal).map(|()| false)
            }
        });
        match result {
            Ok(true) => {
                writers::settled(key, false);
                tracing::info!(pool, home = %fm.home_id, "the newest side of a Fast mirror is on record");
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                if e.1 == ssd_tier::NEWEST_HAS_GAPS {
                    writers::give_up(&key);
                } else {
                    writers::settled(key, true);
                }
                tracing::warn!(pool, home = %fm.home_id, %e, "the newest files of a Fast mirror can't be copied");
                Ok(false)
            }
        }
    }

    /// Returns the disks that are proven unchanged. Their homes are closed.
    fn compare(
        &mut self,
        pool: &str,
        layout: &Layout,
        back: &BTreeSet<String>,
        asked: &BTreeSet<String>,
        verdicts: &mut BTreeMap<String, Returned>,
        automatic: bool,
    ) -> Result<BTreeSet<String>> {
        let epoch = self.loss_epoch(pool)?;
        self.journal.still()?;
        let layout = &super::disk_move::spread(self, pool, layout)?;
        let (absent, present) = comparison_members(layout, back, |members| {
            self.current(&self.history(pool)?, members.iter().copied(), true)
                .map(drop)
        })?;
        let homes: Vec<&str> = layout
            .homes()
            .filter(|a| !layout.home_given_up(a))
            .filter(|a| layout.home_uses(a, |m| asked.contains(m)))
            .collect();
        self.release_all(pool, layout, &homes)?;
        // A returning mirror disk may also hold ordinary Btrfs volumes.
        // Opening whole groups would revive unrelated stale legs on the
        // other side. Leave tiered and cached layouts to full activation.
        let scoped = homes
            .iter()
            .any(|a| layout.fast_mirrors.iter().any(|f| f.fs_uuid == *a))
            && homes.iter().all(|a| {
                layout.caches(a).next().is_none()
                    && !layout.parity_sets.iter().any(|p| p.fs_uuid == *a)
            });
        let mut same = BTreeSet::new();
        for m in present {
            open_volumes(&self.journal, pool, m, scoped.then_some((layout, &homes)))?;
        }
        let mut moving = super::disk_move::open_job(self, pool)?;
        let changing = parity::rebuild::pending(&self.journal, pool)?.is_some();
        for guid in asked {
            if let Some(job) = &mut moving
                && layout.home_uses(&job.area_uuid, |m| m == guid)
            {
                super::disk_move::rejoin(self, job, guid)?;
            }
            let moves = moving.as_ref().map(|job| job.area_uuid.as_str());
            let mut copy_differs = false;
            let mut apart = None;
            let mut offers = BTreeSet::new();
            let result = homes
                .iter()
                .filter(|a| layout.home_uses(a, |m| m == guid) && Some(**a) != moves)
                .try_for_each(|area| {
                    unchanged(
                        &self.journal,
                        pool,
                        layout,
                        area,
                        guid,
                        back,
                        &absent,
                        changing,
                    )
                    .or_else(|e| {
                        // The owner is asked once for all folders.
                        if e.1 != parity::together::APART {
                            copy_differs = e.1 == "copies of different age"
                                && layout.areas.iter().any(|a| a.fs_uuid == *area);
                            return Err(e);
                        }
                        offers.insert((*area).to_owned());
                        apart = Some(e);
                        Ok(())
                    })
                });
            let result = result.and(apart.map_or(Ok(()), Err));
            {
                let mut last = only_apart();
                let k = (pool.to_owned(), guid.clone());
                if copy_differs || matches!(&result, Err(e) if e.1 == parity::together::APART) {
                    last.insert(k, offers);
                } else {
                    last.remove(&k);
                }
            }
            match result {
                Ok(()) => {
                    same.insert(guid.clone());
                }
                Err(e) if e.0 == "storage-state-unavailable" => {
                    tracing::warn!(pool, member = %guid, %e, "returned disk not readable");
                }
                Err(e) => {
                    tracing::warn!(pool, member = %guid, %e, "returned disk not taken back");
                    let key = (pool.to_owned(), guid.clone());
                    match all_newer_elsewhere(&self.journal, pool, layout, guid) {
                        Ok(homes) => {
                            if let Some(loss) = &epoch {
                                only_older().insert(key, (loss.clone(), homes));
                            }
                        }
                        Err(e) => {
                            only_older().remove(&key);
                            if automatic
                                && matches!(
                                    e.0,
                                    "storage-state-unavailable" | "smart-provider-failed"
                                )
                            {
                                tracing::warn!(pool, member = %guid, %e, "cannot yet prove which disk is older");
                                continue;
                            }
                            tracing::info!(pool, member = %guid, %e, "it can only be left out");
                        }
                    }
                    verdicts.insert(guid.clone(), Returned::Different);
                }
            }
        }
        for area in &homes {
            let mut rest = layout.clone();
            rest.local.missing.retain(|g| !same.contains(g));
            release(pool, &rest, area)?;
            let missing = &layout.local.missing;
            let stopped = !layout.home_readable(area, |m| missing.contains(m));
            let waits = rest.home_uses(area, |m| rest.local.missing.contains(m));
            let j = &self.journal;
            let mut sets = layout.parity_sets.iter().filter(|s| s.fs_uuid == *area);
            if waits {
                for set in sets.filter(|_| stopped) {
                    parity::session::note_gone(j, pool, set)?;
                }
            } else if !stopped {
                for set in sets {
                    parity::session::check_when_whole(j, pool, set, |_| true)?;
                }
            } else {
                for set in sets.clone() {
                    parity::session::check_after_loss(j, pool, set)?;
                }
                if let Some(set) = sets.find(|s| parity::session::unproven(j, pool, &s.home_id)) {
                    parity::session::take_reports(j, pool, set)?;
                } else if super::damage::file_system_errors(j, pool)?.contains(*area) {
                    super::damage::blame_loss(j, pool, area)?;
                }
            }
        }
        Ok(same)
    }

    pub(super) fn returned_to(&self, pool: &str, layout: &Layout, area: &str) -> Option<Returned> {
        self.returned(pool).ok()?.into_iter().find_map(|(g, why)| {
            (layout.local.missing.contains(&g) && layout.home_uses(area, |m| m == g)).then_some(why)
        })
    }
}

pub(super) fn open_volumes(
    j: &Journal,
    pool: &str,
    m: &Member,
    selected: Option<(&Layout, &[&str])>,
) -> Result<()> {
    if m.luks.is_some() && crypto::verify_mapper(m).is_err() {
        crypto::discard_stale(m)?;
    }
    crypto::activate(j, pool, std::slice::from_ref(m))?;
    if lvm("pvs", &[&super::linux::pv(m)]).is_err() {
        let _hold = RecordDisk::preview(m.clone())?;
        command(
            "lvmdevices",
            &[
                "--devicesfile",
                super::linux::DEVICES,
                "--adddev",
                &super::linux::pv(m),
            ],
        )?;
    }
    provision::report(pool, m)?;
    if let Some((layout, homes)) = selected {
        for area in homes {
            if layout.home_stored_on(area, |id| id == m.records_guid) {
                for lv in volumes(pool, layout, m, area, true) {
                    lvm_on(m, "lvchange", &["-ay", "--activationmode", "complete", &lv])?;
                }
            }
        }
        return Ok(());
    }
    let group = provision::vg(pool, m);
    lvm_on(
        m,
        "vgchange",
        &["-ay", "--activationmode", "complete", &group],
    )?;
    Ok(())
}

/// The folders that nobody can read without this disk, and whether each is
/// deleted or an old copy.
pub(super) fn only_copies(layout: &Layout, disk: &str) -> BTreeSet<(String, bool)> {
    let lost = |m: &str| m == disk || layout.lost(m);
    let needed =
        |home: &str| layout.home_uses(home, |m| m == disk) && !layout.home_readable(home, lost);
    let needed = |home: &str| needed(home) && !layout.home_given_up(home);
    let folders = layout.folders.iter().filter(|f| needed(&f.area));
    folders
        .map(|f| (f.name.clone(), f.retained_until.is_some()))
        .collect()
}

fn folder_names(layout: &Layout, on: impl Fn(&str) -> bool) -> Vec<String> {
    let folders = layout.folders.iter();
    let names: BTreeSet<&String> = folders.filter(|f| on(&f.area)).map(|f| &f.name).collect();
    names.into_iter().cloned().collect()
}

/// Let go of a disk the pool no longer uses, so that it can be erased.
pub(super) fn close_volumes(pool: &str, m: &Member) -> Result<()> {
    if provision::report(pool, m).is_ok() {
        lvm_on(m, "vgchange", &["-an", &provision::vg(pool, m)])?;
    }
    crypto::discard_stale(m)
}

#[test]
fn returning_one_disk_preserves_a_loss_recorded_during_comparison() {
    let (dir, mut s, pool, layout, disks, _files) = super::tests::setup();
    super::tests::create(&mut s, &pool, &layout, &disks).unwrap();
    let first = BTreeSet::from([layout.members[0].records_guid.clone()]);
    let second = BTreeSet::from([layout.members[1].records_guid.clone()]);
    record(&s.journal, &pool, &first).unwrap();
    let comparing = incident(&s.journal, &pool).unwrap();
    record(&s.journal, &pool, &second).unwrap();
    subtract(&s.journal, &pool, &comparing).unwrap();
    drop(s);
    let reopened = Store::fixture(dir.path(), false).unwrap();
    assert_eq!(incident(&reopened.journal, &pool).unwrap(), second);
}

#[test]
fn taking_back_a_disk_keeps_unrelated_homes_open_during_commit() {
    use super::tests::{create, setup};
    let (_dir, mut s, pool, layout, disks, _files) = setup();
    let first = create(&mut s, &pool, &layout, &disks).unwrap();
    let pulled = BTreeSet::from([layout.members[1].records_guid.clone()]);
    s.stop = Some("head");
    let op = enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate;
    let decided = s.commit(&pool, Some(&first), op, &first.digest, &layout, &disks);
    assert!(decided.is_err() && known_layout(&s.journal, &pool).unwrap().is_none());
    let (lost, found) = still_lost(&s.journal, &pool, &pulled).unwrap();
    assert!(lost == pulled && found == Some(layout));
}

#[test]
fn a_decided_loss_does_not_close_the_pool_before_its_layout_is_recorded() {
    use super::records::digest;
    use super::tests::{create, setup};
    let (_dir, mut s, pool, mut l, d, _files) = setup();
    let first = create(&mut s, &pool, &l, &d).unwrap();
    let ids: Vec<_> = l.members.iter().map(|m| m.records_guid.clone()).collect();
    let pulled = BTreeSet::from([ids[1].clone()]);
    let (lost, layout) = still_lost(&s.journal, &pool, &pulled).unwrap();
    assert!(lost == pulled && layout.is_some());
    l.retired.push(l.members.pop().unwrap());
    s.stop = Some("head");
    let op = enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate;
    let decided = s.commit(&pool, Some(&first), op, &digest(b"on"), &l, &d[..1]);
    assert!(decided.is_err() && known_layout(&s.journal, &pool).unwrap().is_none());
    assert!(still_lost(&s.journal, &pool, &pulled).unwrap().0.is_empty());
    // Another disk in the same moment still closes the whole pool.
    let (lost, layout) = still_lost(&s.journal, &pool, &ids.iter().cloned().collect()).unwrap();
    assert!(lost == BTreeSet::from([ids[0].clone()]) && layout.is_none());
}

#[test]
fn a_disk_with_the_only_copy_of_a_folder_never_leaves_by_itself() {
    let (_dir, s, pool, mut l, _disks, _files) = super::tests::setup();
    let ids: Vec<_> = l.members.iter().map(|m| m.records_guid.clone()).collect();
    l.folders.push(super::records::Folder {
        id: super::nonce().unwrap(),
        name: "docs".into(),
        area: l.areas[0].fs_uuid.clone(),
        subvolume_id: 257,
        subvolume_uuid: String::new(),
        grants: vec![],
        snapshots: vec![],
        previous_versions: None,
        retained_until: None,
        retained_from: None,
    });
    let can = |l: &Layout, id: &String| {
        all_readable(&s.journal, &pool, l.clone(), &BTreeSet::from([id.clone()])).unwrap()
    };
    assert!(can(&l, &ids[1]));
    l.areas[0].preset = enzimos_server_protocol::SmartPreset::Fast;
    l.areas[0].legs.pop();
    assert!(can(&l, &ids[1]) && !can(&l, &ids[0]));
}

#[test]
fn a_single_copy_can_share_a_returning_disk_with_an_older_mirror_leg() {
    let (_dir, _, _, mut layout, _, _) = super::tests::setup();
    let mut single = layout.areas[0].clone();
    let disk = single.legs[0].clone();
    let mut missing = BTreeSet::from([disk.clone()]);
    assert_eq!(single_and_mirrors(&layout, &missing), None);
    single.fs_uuid = "single".into();
    single.legs.truncate(1);
    single.preset = enzimos_server_protocol::SmartPreset::Fast;
    layout.areas.push(single);
    assert_eq!(single_and_mirrors(&layout, &missing), Some(disk.as_str()));
    missing.insert(layout.areas[0].legs[1].clone());
    assert_eq!(single_and_mirrors(&layout, &missing), None);
}

#[test]
fn a_read_cache_only_has_copies_when_every_save_went_to_the_origin() {
    use super::{
        policy::CacheMode,
        ssd_tier::{CacheOwnership, tests::sample_record},
    };
    let (_dir, _, _, mut layout, _, _) = super::tests::setup();
    layout.areas[0].legs.truncate(1);
    let area = &layout.areas[0];
    for exclusively_writethrough in [true, false] {
        let ownership = CacheOwnership::Attached {
            attachment_generation: 1,
            mode: CacheMode::WriteThrough,
            exclusively_writethrough,
        };
        let mut cache = sample_record(CacheMode::WriteThrough, ownership);
        cache.home_id = area.fs_uuid.replace('-', "");
        layout.cache_attachments = vec![cache];
        assert_eq!(single_origin(&layout, area), exclusively_writethrough);
    }
}

#[test]
fn a_disk_the_owner_had_leave_is_never_offered_again() {
    use super::tests::{create, setup};
    let (_dir, mut s, pool, l, d, _files) = setup();
    create(&mut s, &pool, &l, &d).unwrap();
    let disk = l.members[1].records_guid.clone();
    record(&s.journal, &pool, &BTreeSet::from([disk.clone()])).unwrap();
    let returned = BTreeMap::from([(disk.clone(), Returned::Different)]);
    s.journal.replace(&returned_path(&pool), &returned).unwrap();
    let compare = || {
        let epoch = s.loss_epoch(&pool).unwrap().unwrap();
        only_older().insert((pool.clone(), disk.clone()), (epoch, BTreeSet::new()));
    };
    compare();
    assert_eq!(s.usable_again(&pool).unwrap(), Some(disk.clone()));
    subtract(&s.journal, &pool, &BTreeSet::from([disk.clone()])).unwrap();
    record(&s.journal, &pool, &BTreeSet::from([disk.clone()])).unwrap();
    assert_eq!(s.usable_again(&pool).unwrap(), None);
    compare();
    assert_eq!(s.usable_again(&pool).unwrap(), Some(disk.clone()));
    note_stopped(&s.journal, &pool, &BTreeSet::from([disk.clone()])).unwrap();
    assert_eq!(s.usable_again(&pool).unwrap(), None);
    s.journal
        .replace(&stopped_path(&pool), &BTreeSet::<String>::new())
        .unwrap();
    let failed = BTreeMap::from([(disk, BTreeSet::<String>::new())]);
    let path = format!("pools/{pool}/failed-disks");
    s.journal.replace(&path, &failed).unwrap();
    assert_eq!(s.usable_again(&pool).unwrap(), None);
}

#[test]
fn independent_returns_require_current_records_before_comparison() {
    let (_dir, mut store, pool, mut layout, disks, _files) = super::tests::setup();
    super::tests::create(&mut store, &pool, &layout, &disks).unwrap();
    let first = layout.areas[0].legs.clone();
    let mut second = layout.areas[0].clone();
    second.fs_uuid = "second".into();
    let c = super::tests::member(3);
    let d = super::tests::member(4);
    second.legs = vec![c.records_guid.clone(), d.records_guid.clone()];
    layout.local.missing.extend(second.legs.clone());
    layout.areas.push(second);
    layout.local.missing.extend(first.clone());
    let mut back = layout.local.missing.clone();
    back.remove(&d.records_guid);
    layout.members.extend([c, d]);
    let waiting = waiting_for_group(&layout, &back);
    back.retain(|g| !waiting.contains(g.as_str()));
    assert_eq!(back, BTreeSet::from([first[0].clone(), first[1].clone()]));
    record(&store.journal, &pool, &layout.local.missing).unwrap();
    // Only the first disk is being judged. The other one's older record
    // must stop the comparison before it reaches any volume.
    let mut opened = false;
    let result = comparison_members(&layout, &back, |members| {
        require(
            !members.iter().any(|m| m.records_guid == first[1]),
            "old record",
        )
    })
    .map(|_| opened = true);
    assert_eq!(result.unwrap_err().1, "old record");
    assert!(!opened);
    assert_eq!(
        incident(&store.journal, &pool).unwrap(),
        layout.local.missing
    );
}
