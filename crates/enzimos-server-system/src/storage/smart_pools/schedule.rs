//! Automatic snapshots of Smart folders. Taking one and removing old ones both
//! wait until nothing else works on the pool, and then catch up once.
use super::backend::Operation;
use super::linux::{command, mounted};
use super::media::RecordDisk;
use super::records::{Snapshot, digest, encode};
use super::store::IntentMount;
use super::{Folder, Layout, Result, Revision, Store, invalid, require, unavailable};
use crate::storage::{
    snapshots::{Kind, auto_name, plan_tick},
    state::StateFiles,
};
use enzimos_server_protocol::{SmartOperation, SnapshotPolicy};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};

/// Leaves room for snapshots taken by hand below the limit of the records.
const MOST: u32 = 200;
/// Saving waits while the records change, so a long list is spread out.
const AT_ONCE: usize = 4;
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plans {
    /// When snapshots last went early to make room.
    #[serde(default)]
    trimmed: BTreeMap<String, i64>,
    /// Folders without a schedule whose automatic snapshots are to go.
    #[serde(default)]
    clearing: BTreeSet<String>,
    /// Taken out of the records, or about to be, and not deleted yet.
    #[serde(default)]
    leaving: Vec<Leaving>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Leaving {
    area: String,
    folder: String,
    snapshot: Snapshot,
}

/// Why a due snapshot is not taken yet, by folder.
static WAITING: LazyLock<Mutex<HashMap<String, Wait>>> = LazyLock::new(Default::default);

/// A home that is being freed: its free bytes before the last removal, or the
/// time until which removing more is pointless.
#[derive(Clone, Copy)]
enum Freeing {
    Before(u64),
    Until(i64),
}
static FREEING: LazyLock<Mutex<HashMap<String, Freeing>>> = LazyLock::new(Default::default);

/// Pools searched for snapshots that no record names, once after each start.
static SEARCHED: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Default::default);

fn searched(pool: &str) -> bool {
    SEARCHED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(pool)
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/snapshot-schedules")
}

#[derive(Clone, Copy)]
struct Wait {
    reason: &'static str,
    task: Option<&'static str>,
}

fn active_task(pool: &str) -> Option<&'static str> {
    let owners = super::pool_owners().lock().ok()?;
    match owners.get(pool)?.0.as_str() {
        "smart-pool-scrub" | "smart-parity-set-scrub" => Some("check"),
        super::REPAIR | super::REFILL | super::REPLACING => Some("repair"),
        super::COPY | super::disk_move::OWNER => Some("copy"),
        "smart-pool-audit" => Some("audit"),
        super::ready::OWNER | "smart-parity-expand" => Some("prepare"),
        _ => None,
    }
}

fn wait(folder: &str, reason: Option<&'static str>) {
    remember(folder, reason.map(|reason| Wait { reason, task: None }));
}

fn busy(folder: &str, pool: &str) {
    remember(
        folder,
        Some(Wait {
            reason: "busy",
            task: active_task(pool),
        }),
    );
}

fn remember(folder: &str, reason: Option<Wait>) {
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    match reason {
        Some(reason) => waiting.insert(folder.into(), reason),
        None => waiting.remove(folder),
    };
}

pub(super) fn parse(params: &serde_json::Value) -> Result<SnapshotPolicy> {
    let policy = serde_json::from_value(params["policy"].clone()).map_err(invalid)?;
    check(&policy)?;
    Ok(policy)
}

pub(crate) fn check(policy: &SnapshotPolicy) -> Result<()> {
    let total = [policy.hourly, policy.daily, policy.weekly, policy.monthly]
        .into_iter()
        .try_fold(0u32, u32::checked_add);
    require(
        total.is_some_and(|n| n <= MOST),
        "Keep at most 200 automatic snapshots of a folder.",
    )
}

/// Leaves out the schedule of a folder that keeps nothing.
pub(super) fn set_policy(
    state: &StateFiles,
    pool: &str,
    folder: &str,
    policy: SnapshotPolicy,
) -> Result<()> {
    let key = format!("{pool}/{folder}");
    let off = policy == SnapshotPolicy::default();
    state
        .update_durable(|s| {
            s.restored_snapshot_policies.remove(&key);
            if off {
                s.smart_snapshot_policies.remove(&key);
            } else {
                s.smart_snapshot_policies.insert(key, policy);
            }
            Ok(())
        })
        .map_err(|e| unavailable(e.1))?;
    if off {
        wait(folder, None);
    }
    Ok(())
}

/// The numbers of a restored schedule, raised to the snapshots that the folder
/// has. It may have got them after the settings backup.
fn raised(policy: SnapshotPolicy, folder: &Folder) -> SnapshotPolicy {
    let there = Kind::ALL.map(|kind| {
        let of = |s: &&Snapshot| kinds(s).any(|k| k == kind);
        folder.snapshots.iter().filter(of).count() as u32
    });
    let mut left = MOST;
    let mut raised = there.map(|n| {
        let n = n.min(left);
        left -= n;
        n
    });
    let saved = [policy.hourly, policy.daily, policy.weekly, policy.monthly];
    for (n, saved) in raised.iter_mut().zip(saved) {
        let more = saved.saturating_sub(*n).min(left);
        *n += more;
        left -= more;
    }
    let [hourly, daily, weekly, monthly] = raised;
    SnapshotPolicy {
        hourly,
        daily,
        weekly,
        monthly,
    }
}

/// Restored schedules must not remove what they find.
fn meet_restored(state: &StateFiles, pool: &str, layout: &Layout) -> Result<()> {
    let all = state.durable_checked().map_err(|e| unavailable(e.1))?;
    for folder in &layout.folders {
        let key = format!("{pool}/{}", folder.id);
        if !all.restored_snapshot_policies.contains(&key) {
            continue;
        }
        if let Some(policy) = all.smart_snapshot_policies.get(&key) {
            set_policy(state, pool, &folder.id, raised(*policy, folder))?;
        }
    }
    Ok(())
}

pub(super) fn policies(state: &StateFiles, pool: &str) -> Result<BTreeMap<String, SnapshotPolicy>> {
    let all = state.durable_checked().map_err(|e| unavailable(e.1))?;
    Ok(all
        .smart_snapshot_policies
        .into_iter()
        .filter_map(|(key, policy)| {
            let (of, folder) = key.split_once('/')?;
            (of == pool).then(|| (folder.to_owned(), policy))
        })
        .collect())
}

/// The snapshot that a request names.
pub(super) fn chosen<'a>(
    layout: &'a Layout,
    params: &serde_json::Value,
) -> Result<(&'a Folder, &'a Snapshot)> {
    layout
        .folders
        .iter()
        .find(|f| params["folder"] == f.id && f.retained_until.is_none())
        .and_then(|f| {
            let snapshot = f.snapshots.iter().find(|s| params["snapshot"] == s.id)?;
            Some((f, snapshot))
        })
        .ok_or_else(|| invalid("missing snapshot"))
}

pub(super) fn unused(id: &str) -> Result<()> {
    if in_use(id)? { Err(used()) } else { Ok(()) }
}

fn used() -> crate::operation::Refusal {
    crate::operation::Refusal(
        "smart-snapshot-in-use",
        "This snapshot is being used right now. Try again when nobody has its files open and no restore is running.".into(),
    )
}

impl Store {
    fn snapshot_plans(&self, pool: &str) -> Result<Plans> {
        let path = path(pool);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(Plans::default())
        }
    }

    /// Whether the automatic snapshots of a folder without a schedule go.
    pub(super) fn clear_snapshots(&self, pool: &str, folder: &str, clear: bool) -> Result<()> {
        let mut plans = self.snapshot_plans(pool)?;
        let changed = if clear {
            plans.clearing.insert(folder.into())
        } else {
            plans.clearing.remove(folder)
        };
        if changed {
            self.journal.replace(&path(pool), &plans)?;
        }
        Ok(())
    }

    /// Remove one snapshot that a person chose.
    pub(super) fn remove_snapshot(&mut self, pool: &str, params: &serde_json::Value) -> Result<()> {
        let (base, layout) = self
            .quiet(pool)?
            .ok_or_else(|| invalid("pool changed, review the change again"))?;
        let (folder, snapshot) = chosen(&layout, params)?;
        require(
            !layout.home_given_up(&folder.area),
            "a disk of this storage is missing",
        )?;
        let mut plans = self.snapshot_plans(pool)?;
        let gone = vec![leaving(folder, snapshot)];
        self.retire_snapshots(&base, &layout, &mut plans, gone)?;
        let layout = self.verified_layout(pool)?;
        if chosen(&layout, params).is_ok() {
            return Err(used());
        }
        // The schedule repeats what fails here.
        if let Err(e) = self.delete_retired(pool, &layout, &mut plans) {
            tracing::warn!(pool, %e, "removed snapshot not deleted yet");
        }
        Ok(())
    }

    /// What the pages show about the schedules of a pool.
    pub(super) fn snapshot_status(&self, pool: &str, folders: &mut [serde_json::Value]) {
        let plans = self.snapshot_plans(pool).unwrap_or_else(|e| {
            tracing::warn!(pool, %e, "snapshot schedules unreadable");
            Plans::default()
        });
        let policies = policies(&StateFiles::system(), pool).unwrap_or_else(|e| {
            tracing::warn!(pool, %e, "snapshot schedules unreadable");
            BTreeMap::new()
        });
        let active = active_task(pool);
        let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        for folder in folders {
            let id = folder["id"].as_str().unwrap_or_default().to_owned();
            folder["snapshotPolicy"] =
                serde_json::json!(policies.get(&id).copied().unwrap_or_default());
            let waiting = waiting.get(&id).filter(|_| policies.contains_key(&id));
            folder["snapshotWaiting"] = serde_json::json!(waiting.map(|w| w.reason));
            folder["snapshotWaitingFor"] = serde_json::json!(
                waiting
                    .and_then(|w| w.task)
                    .filter(|task| Some(*task) == active)
            );
            folder["snapshotsClearing"] =
                serde_json::json!(plans.clearing.contains(&id) && !policies.contains_key(&id));
            folder["snapshotsTrimmedAt"] = serde_json::json!(plans.trimmed.get(&id));
        }
    }

    /// The pool as recorded, if nothing is changing, checking or repairing it.
    fn quiet(&self, pool: &str) -> Result<Option<(Revision, Box<Layout>)>> {
        let h = self.history(pool)?;
        if super::pool_busy(pool)
            || h.destroyed
            || !h.settled()
            || self.has_active_job(pool)?
            || self.access_change(pool)?.is_some()
        {
            return Ok(None);
        }
        let Some(revision) = h.tip().cloned() else {
            return Ok(None);
        };
        let layout = self.verified_layout(pool)?;
        if layout.needs_repair()
            || super::adoption::unfinished(self, pool, &layout)?
            || super::activation::writable(pool, &layout).is_err()
        {
            return Ok(None);
        }
        Ok(Some((revision, layout)))
    }

    /// Take snapshots out of the records and delete them after. A crash in
    /// between leaves them listed, so their space is not lost.
    fn retire_snapshots(
        &mut self,
        base: &Revision,
        layout: &Layout,
        plans: &mut Plans,
        gone: Vec<Leaving>,
    ) -> Result<()> {
        let pool = &base.pool;
        let mut leaving = Vec::new();
        for item in gone {
            if super::readiness::release_snapshot(&item.snapshot.id)? {
                leaving.push(item);
            }
        }
        if leaving.is_empty() {
            return Ok(());
        }
        plans.leaving.extend(leaving.iter().cloned());
        self.journal.replace(&path(pool), plans)?;
        let mut next = layout.clone();
        for f in &mut next.folders {
            f.snapshots
                .retain(|s| leaving.iter().all(|gone| gone.snapshot != *s));
        }
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.commit(
            pool,
            Some(base),
            SmartOperation::SmartFolderSnapshot,
            &digest(&encode(&leaving)?),
            &next,
            &disks,
        )?;
        drop(disks);
        self.advance_live(base)
    }

    /// Delete what the records no longer name. A person or a restore that
    /// still reads one keeps it until the next round.
    fn delete_retired(&mut self, pool: &str, layout: &Layout, plans: &mut Plans) -> Result<()> {
        if plans.leaving.is_empty() {
            return Ok(());
        }
        let recorded: BTreeSet<&str> = layout
            .folders
            .iter()
            .flat_map(|f| &f.snapshots)
            .map(|s| s.id.as_str())
            .collect();
        let mut left = Vec::new();
        let mut turns = AT_ONCE;
        let mut idle = BTreeMap::new();
        for item in std::mem::take(&mut plans.leaving) {
            if recorded.contains(item.snapshot.id.as_str()) || layout.home_given_up(&item.area) {
                continue;
            }
            // Without its home there is nothing left to delete.
            let Ok(home) = super::snapshots::home_root(pool, layout, &item.area) else {
                continue;
            };
            let idle = match idle.get(&home) {
                Some(idle) => *idle,
                None => {
                    // A home that didn't open waits, and the others go on.
                    let ready = cleaning(&home).is_ok_and(|busy| !busy);
                    *idle.entry(home.clone()).or_insert(ready)
                }
            };
            if turns == 0 || !idle || in_use(&item.snapshot.id)? {
                left.push(item);
                continue;
            }
            turns -= 1;
            if let Err(e) = super::snapshots::delete(pool, layout, &item.area, &item.snapshot) {
                tracing::warn!(pool, %e, "old snapshot not deleted yet");
                left.push(item);
            }
        }
        plans.leaving = left;
        self.journal.replace(&path(pool), plans)
    }
}

/// Whether a process has this snapshot open. Windows reads it through a mount
/// of its own, which refuses to go while it is used.
pub(super) fn in_use(id: &str) -> Result<bool> {
    let name = format!("/.history-{id}");
    let inside = |link: &std::path::Path| {
        std::fs::read_link(link).is_ok_and(|to| to.to_string_lossy().contains(&name))
    };
    for process in std::fs::read_dir("/proc").map_err(unavailable)?.flatten() {
        if !process
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let process = process.path();
        if inside(&process.join("cwd"))
            || std::fs::read_dir(process.join("fd"))
                .is_ok_and(|mut open| open.any(|fd| fd.is_ok_and(|fd| inside(&fd.path()))))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether Btrfs still frees the space of deleted snapshots here.
fn cleaning(home: &str) -> Result<bool> {
    Ok(!command("btrfs", &["subvolume", "list", "-d", home])?
        .trim()
        .is_empty())
}

/// What saves must find free before snapshots may hold on to more.
fn reserve(total: u64) -> u64 {
    (total / 20).clamp(1 << 30, 20 << 30)
}

fn has_room(pool: &str, layout: &Layout, area: &str) -> Result<(bool, u64)> {
    let home = super::snapshots::home_root(pool, layout, area)?;
    require(mounted(&home, area, 5)?, "snapshot home not mounted")?;
    let (total, free) =
        super::telemetry::fs_space(true, &home).ok_or_else(|| invalid("unknown free space"))?;
    let reserve = reserve(total);
    if free >= reserve {
        return Ok((true, free));
    }
    // Only these homes still grow into free space of the pool.
    let grows = layout.areas.iter().any(|a| {
        a.fs_uuid == area
            && super::writers::is_growable_area(a)
            && !super::writers::home_has_attached_cache(layout, area)
    });
    if !grows {
        return Ok((false, free));
    }
    let charge = super::writers::budget::Charge {
        data: reserve,
        metadata: 0,
        allocate: true,
        deletes: false,
    };
    let room = super::writers::budget::assess(pool, layout, area, charge, 0, &BTreeMap::new())?;
    Ok((room != super::writers::Capacity::Full, free))
}

fn kinds(s: &Snapshot) -> impl Iterator<Item = Kind> {
    Kind::ALL
        .into_iter()
        .filter(|k| s.automatic.iter().any(|name| name == k.name()))
}

/// The kinds a new snapshot is due for, and the automatic snapshots that no
/// kind keeps any longer.
fn due<'a>(
    now: i64,
    tz: &TimeZone,
    policy: &SnapshotPolicy,
    folder: &'a Folder,
) -> (Vec<String>, Vec<&'a Snapshot>) {
    let names = |s: &Snapshot| {
        kinds(s)
            .map(|k| auto_name(k, s.created))
            .collect::<Vec<_>>()
    };
    let all: Vec<String> = folder.snapshots.iter().flat_map(names).collect();
    let plan = plan_tick(now, tz, policy, &all);
    let take = Kind::ALL
        .into_iter()
        .filter(|k| plan.create.contains(&auto_name(*k, now)))
        .map(|k| k.name().to_owned())
        .collect();
    let old = folder
        .snapshots
        .iter()
        .filter(|s| {
            let names = names(s);
            !names.is_empty() && names.iter().all(|n| plan.destroy.contains(n))
        })
        .collect();
    (take, old)
}

/// The automatic snapshots that may go early, oldest first. The newest of each kind
/// stays, and everything of the last day, or filling a folder by mistake
/// would also remove the way back.
fn spare<'a>(
    now: i64,
    folders: impl Iterator<Item = &'a Folder>,
) -> Vec<(&'a Folder, &'a Snapshot)> {
    expendable(now, now - DAY, folders)
}

fn expendable<'a>(
    now: i64,
    cutoff: i64,
    folders: impl Iterator<Item = &'a Folder>,
) -> Vec<(&'a Folder, &'a Snapshot)> {
    let mut list: Vec<_> = folders
        .flat_map(|f| {
            let newest: BTreeSet<&str> = Kind::ALL
                .into_iter()
                .filter_map(|kind| {
                    f.snapshots
                        .iter()
                        // A date in the future says nothing about its age.
                        .filter(|s| s.created <= now && kinds(s).any(|k| k == kind))
                        .max_by_key(|s| s.created)
                })
                .map(|s| s.id.as_str())
                .collect();
            f.snapshots
                .iter()
                .filter(move |s| {
                    kinds(s).next().is_some()
                        && !newest.contains(s.id.as_str())
                        && s.created <= cutoff
                })
                .map(move |s| (f, s))
        })
        .collect();
    list.sort_by_key(|(_, s)| s.created);
    list
}

fn leaving(f: &Folder, s: &Snapshot) -> Leaving {
    Leaving {
        area: f.area.clone(),
        folder: f.id.clone(),
        snapshot: s.clone(),
    }
}

/// Runs the schedules of every pool.
pub fn tick(mount: &IntentMount, state: &StateFiles, now: i64) -> Result<()> {
    let pools = Store::review(mount.clone())?.enrolled_pools()?;
    let mut result = Ok(());
    for pool in pools {
        if super::writers::cohort::stopping() {
            break;
        }
        let done = tick_pool(mount, state, &pool, now);
        if let Some(e) = super::news(&pool, "snapshots", &done) {
            tracing::warn!(%pool, %e, "snapshot schedule deferred");
        }
        result = done.and(result);
    }
    result
}

fn tick_pool(mount: &IntentMount, state: &StateFiles, pool: &str, now: i64) -> Result<()> {
    let tz = crate::timezone::current();
    let mut take = Vec::new();
    {
        let mut s = Store::until_change(mount.clone())?;
        let mut plans = s.snapshot_plans(pool)?;
        let mut policies = policies(state, pool)?;
        if policies.is_empty()
            && plans.clearing.is_empty()
            && plans.leaving.is_empty()
            && searched(pool)
        {
            return Ok(());
        }
        let Some((base, layout)) = s.quiet(pool)? else {
            // The records may be unreadable now, so every schedule waits.
            for folder in policies.keys() {
                busy(folder, pool);
            }
            return Ok(());
        };
        let ids: BTreeSet<&str> = layout.folders.iter().map(|f| f.id.as_str()).collect();
        // A lost folder keeps its schedule and its records as they are.
        let there = |f: &&Folder| !layout.home_given_up(&f.area);
        for f in layout.folders.iter().filter(|f| !there(f)) {
            wait(&f.id, None);
        }
        for gone in policies.keys().filter(|id| !ids.contains(id.as_str())) {
            set_policy(state, pool, gone, SnapshotPolicy::default())?;
        }
        let clearing = plans.clearing.len();
        plans.clearing.retain(|id| {
            let folder = layout.folders.iter().find(|f| f.id == *id);
            !policies.contains_key(id)
                && folder.is_some_and(|f| f.snapshots.iter().any(|s| kinds(s).next().is_some()))
        });
        if plans.clearing.len() != clearing {
            s.journal.replace(&path(pool), &plans)?;
        }
        meet_restored(state, pool, &layout)?;
        policies = self::policies(state, pool)?;
        policies.retain(|id, _| ids.contains(id.as_str()));
        plans.trimmed.retain(|id, _| ids.contains(id.as_str()));
        if !searched(pool) {
            let folders = layout.folders.iter().filter(there);
            let areas: BTreeSet<&str> = folders.map(|f| f.area.as_str()).collect();
            let mut all = true;
            for area in areas {
                // A home that didn't open must not hold up the others.
                let found = super::snapshots::unrecorded(pool, &layout, area).unwrap_or_else(|e| {
                    tracing::warn!(pool, area, %e, "leftover snapshots not searched");
                    all = false;
                    Vec::new()
                });
                for (folder, snapshot) in found {
                    if plans.leaving.iter().all(|l| l.snapshot.id != snapshot.id) {
                        plans.leaving.push(Leaving {
                            area: area.into(),
                            folder,
                            snapshot,
                        });
                    }
                }
            }
            if all {
                let mut searched = SEARCHED.lock().unwrap_or_else(|e| e.into_inner());
                searched.insert(pool.into());
            }
        }
        s.delete_retired(pool, &layout, &mut plans)?;

        let mut gone = Vec::new();
        let live = layout.folders.iter().filter(|f| f.retained_until.is_none());
        for f in live.filter(there) {
            if plans.clearing.contains(&f.id) {
                let automatic = f.snapshots.iter().filter(|s| kinds(s).next().is_some());
                gone.extend(automatic.map(|s| leaving(f, s)));
            }
            let Some(policy) = policies.get(&f.id) else {
                continue;
            };
            let (kinds, old) = due(now, &tz, policy, f);
            if f.snapshots.len() < 256 || kinds.is_empty() {
                gone.extend(old.into_iter().map(|s| leaving(f, s)));
            }
            if kinds.is_empty() {
                wait(&f.id, None);
            } else {
                take.push((f.clone(), kinds));
            }
        }
        let folders = layout.folders.iter().filter(there);
        let areas: BTreeSet<&str> = folders.map(|f| f.area.as_str()).collect();
        let mut full = BTreeSet::new();
        let mut timeless = BTreeSet::new();
        let mut unknown = BTreeSet::new();
        for area in areas {
            let folders = || {
                layout
                    .folders
                    .iter()
                    .filter(move |f| f.area == area && f.retained_until.is_none())
            };
            if !folders().any(|f| policies.contains_key(&f.id)) {
                continue;
            }
            // More snapshots would take more of the room for records.
            let root = super::snapshots::home_root(pool, &layout, area)?;
            if super::keep::crowded(&root).unwrap_or(false) {
                full.insert(area.to_owned());
            }
            // A home that can't tell must not collect more snapshots.
            let (room, free) = match has_room(pool, &layout, area) {
                Ok(found) => found,
                Err(e) => {
                    tracing::warn!(pool, area, %e, "room for snapshots unknown");
                    unknown.insert(area.to_owned());
                    continue;
                }
            };
            let mut freeing = FREEING.lock().unwrap_or_else(|e| e.into_inner());
            if room {
                freeing.remove(area);
                continue;
            }
            full.insert(area.to_owned());
            // Judge again only when the last removal has given its space back.
            let waits = gone.iter().chain(&plans.leaving).any(|l| l.area == area)
                || cleaning(&super::snapshots::home_root(pool, &layout, area)?).unwrap_or(true);
            if waits {
                continue;
            }
            match freeing.get(area) {
                Some(Freeing::Until(until)) if now < *until => continue,
                Some(Freeing::Before(before)) if free <= *before => {
                    freeing.insert(area.into(), Freeing::Until(now + HOUR));
                    continue;
                }
                _ => {}
            }
            // One that a restore reads must not hold up the others.
            let old = spare(now, folders())
                .into_iter()
                .find(|(_, s)| in_use(&s.id).is_ok_and(|used| !used));
            // A wrong clock makes new snapshots look old.
            if old.is_some() && !super::jobs::clock_synchronized() {
                timeless.insert(area.to_owned());
                continue;
            }
            if let Some((f, snapshot)) = old {
                freeing.insert(area.into(), Freeing::Before(free));
                plans.trimmed.insert(f.id.clone(), now);
                // Ahead of the ordinary ones, which free no space here.
                gone.insert(0, leaving(f, snapshot));
            }
        }
        // At the hard limit a new snapshot cannot precede expiry. Make
        // just one slot, keeping the newest snapshot of every kind.
        for (f, _) in take.iter().take(AT_ONCE) {
            if f.snapshots.len() == 256
                && !gone.iter().any(|l| l.folder == f.id)
                && !unknown.contains(&f.area)
                && !full.contains(&f.area)
                && !super::backend::awaits_check(&s, pool, &layout, &f.area)
                && let Some((_, snapshot)) = expendable(now, now, std::iter::once(f))
                    .into_iter()
                    .find(|(_, s)| in_use(&s.id).is_ok_and(|used| !used))
            {
                gone.push(leaving(f, snapshot));
            }
        }
        gone.truncate(AT_ONCE);
        s.retire_snapshots(&base, &layout, &mut plans, gone)?;
        let current = s.quiet(pool)?;
        if let Some((_, layout)) = &current {
            s.delete_retired(pool, layout, &mut plans)?;
        }
        take.retain(|(f, _)| {
            let reason = if unknown.contains(&f.area) {
                Some("busy")
            } else if timeless.contains(&f.area) {
                Some("clock")
            } else if full.contains(&f.area) {
                Some("room")
            } else if f.snapshots.len() >= 256
                && !current.as_ref().is_some_and(|(_, layout)| {
                    layout
                        .folders
                        .iter()
                        .any(|now| now.id == f.id && now.snapshots.len() < 256)
                })
            {
                Some("limit")
            } else if super::backend::awaits_check(&s, pool, &layout, &f.area) {
                Some("busy")
            } else {
                None
            };
            wait(&f.id, reason);
            reason.is_none()
        });
    }
    let op = Operation::new("smart-folder-snapshot", mount, state);
    let mut result = Ok(());
    // Saving goes on between two snapshots, because each takes Store anew.
    for (f, kinds) in take.into_iter().take(AT_ONCE) {
        if super::pool_busy(pool) {
            busy(&f.id, pool);
            continue;
        }
        let params = serde_json::json!({
            "pool": pool, "folder": f.id, "confirm": f.name, "automatic": kinds,
        });
        match op.run_now(&params) {
            Ok(_) => wait(&f.id, None),
            Err(e) => {
                busy(&f.id, pool);
                tracing::warn!(pool, folder = f.id, %e, "automatic snapshot deferred");
                result = Err(e);
            }
        }
    }
    result
}

#[test]
fn a_restored_schedule_keeps_the_snapshots_that_are_there() {
    let folder = |hourly: usize, daily: usize| Folder {
        previous_versions: None,
        snapshots: (0..hourly + daily)
            .map(|n| Snapshot {
                id: super::nonce().unwrap(),
                subvolume_id: 300,
                subvolume_uuid: String::new(),
                created: n as i64,
                automatic: vec![if n < hourly { "hourly" } else { "daily" }.into()],
            })
            .collect(),
        retained_from: None,
        id: super::nonce().unwrap(),
        name: "docs".into(),
        area: "area".into(),
        subvolume_id: 257,
        subvolume_uuid: String::new(),
        grants: vec![],
        retained_until: None,
    };
    let policy = |hourly, daily, weekly| SnapshotPolicy {
        hourly,
        daily,
        weekly,
        monthly: 0,
    };
    let saved = policy(5, 7, 4);
    assert_eq!(raised(saved, &folder(24, 0)), policy(24, 7, 4));
    // What is there goes before what the schedule may still take.
    assert_eq!(raised(saved, &folder(100, 98)), policy(100, 98, 2));
}

#[test]
fn old_snapshots_go_by_schedule_and_early_only_when_safe() {
    let now = 1_800_000_000;
    let snap = |created: i64, kinds: &[&str]| Snapshot {
        id: super::nonce().unwrap(),
        subvolume_id: 300,
        subvolume_uuid: String::new(),
        created,
        automatic: kinds.iter().map(|k| (*k).to_owned()).collect(),
    };
    let mut folder = Folder {
        previous_versions: None,
        snapshots: vec![
            snap(now - 9 * DAY, &[]),
            snap(now - 5 * DAY, &["hourly", "daily"]),
            snap(now - 4 * DAY, &["hourly"]),
            snap(now - 3 * DAY, &["daily"]),
            snap(now - 2 * HOUR, &["hourly"]),
        ],
        retained_from: None,
        id: super::nonce().unwrap(),
        name: "docs".into(),
        area: "area".into(),
        subvolume_id: 257,
        subvolume_uuid: String::new(),
        grants: vec![],
        retained_until: None,
    };
    let policy = SnapshotPolicy {
        hourly: 2,
        daily: 2,
        weekly: 0,
        monthly: 0,
    };
    let (take, old) = due(now, &TimeZone::UTC, &policy, &folder);
    // Days of downtime are caught up with one snapshot for both kinds.
    assert_eq!(take, ["hourly", "daily"]);
    assert!(old.is_empty());
    folder.snapshots.push(snap(now, &["hourly", "daily"]));
    let (take, old) = due(now, &TimeZone::UTC, &policy, &folder);
    assert!(take.is_empty());
    let old: Vec<i64> = old.iter().map(|s| s.created).collect();
    folder.snapshots.pop();
    assert_eq!(old, [now - 5 * DAY, now - 4 * DAY]);

    let slot = expendable(now, now, std::iter::once(&folder));
    assert_eq!(slot.first().unwrap().1.created, now - 5 * DAY);
    assert_eq!(slot.len(), 2);

    let early = |f: &Folder| {
        spare(now, std::iter::once(f))
            .first()
            .map(|(_, s)| s.created)
    };
    assert_eq!(early(&folder), Some(now - 5 * DAY));
    folder.snapshots.remove(1);
    assert_eq!(early(&folder), Some(now - 4 * DAY));
    folder.snapshots.remove(1);
    // Left are one by hand and the newest of each kind.
    assert_eq!(early(&folder), None);
    // One dated in the future takes no other's place.
    folder.snapshots.push(snap(now + DAY, &["hourly", "daily"]));
    assert_eq!(early(&folder), None);
}

#[test]
fn waiting_snapshot_names_the_pool_check() {
    let pool = "snapshot-wait";
    let lease = super::acquire_pool_lease(pool, "smart-pool-scrub").unwrap();
    busy("waiting-folder", pool);
    drop(lease);
    let saved = WAITING.lock().unwrap().remove("waiting-folder").unwrap();
    assert_eq!(saved.task, Some("check"));
    assert_eq!(active_task(pool), None);
}
