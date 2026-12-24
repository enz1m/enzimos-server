//! Keeps a ZFS pool closed while only older copies of it are connected.
//!
//! ZFS opens a mirror or RAIDZ from the disks it finds and can't know that one
//! that isn't there has newer files. Saving to the older copy would leave two
//! different pools, and ZFS drops one of them once all disks are back. The
//! server remembers which devices missed something, see [`super::zfs_return`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use enzimos_server_protocol::{PoolKind, SplitCopies, SplitCopy};
use serde_json::{Value, json};

use super::encryption::LockedString;
use super::mirror::READ_ONLY;
use super::state::{Away, Durable, ManagedPool, StateFiles};
use super::{health, inventory, pool_crypto, run, try_run};
use crate::operation::Refusal;

/// Closed: only older copies are connected. The ids of the pool's other disks
/// follow a colon.
pub const OLDER: &str = "older-copy";
/// Closed: the connected disks may each have something saved that the others
/// lack.
const BOTH: &str = "older-copy-both";

/// How long a disk may take to show what is on it. One that was resting needs
/// up to 20 seconds. A failing one can take minutes, and then counts as not
/// connected.
const READ: Duration = Duration::from_secs(25);

/// Why a pool isn't opened.
pub struct Older {
    /// Its disks that aren't connected or can't be read.
    pub disks: Vec<String>,
    /// When something was last saved on the connected ones.
    pub time: Option<i64>,
    /// Opening it may drop what only one of the connected disks has.
    split: Option<SplitCopies>,
}

/// What a device of a pool says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Label {
    pool: String,
    guid: String,
    /// The mirror or RAIDZ group it is in, and that group's devices.
    top: String,
    group: Vec<String>,
    log: bool,
    /// Where it was found, for `zpool import`.
    path: String,
    /// Its newest transaction, and when that was.
    last: u64,
    time: Option<i64>,
    /// The transactions it still lists.
    all: BTreeSet<Listed>,
}

/// A transaction a device lists: number, time, checksum, and its place in the
/// list. A later one takes the same place again.
type Listed = (u64, i64, String, String);

/// Reads the output of `zdb -lu`.
fn parse(shown: &str) -> Option<Label> {
    let (pool, guid) = super::zfs_return::label_ids(shown)?;
    let mut top = None;
    let mut group = Vec::new();
    let mut leaf = false;
    let mut log = false;
    let config = shown
        .lines()
        .map(str::trim)
        .skip_while(|l| !l.starts_with("pool_guid: "))
        .take_while(|l| !l.starts_with("Uberblock[") && !l.starts_with("LABEL "));
    for line in config {
        if let Some(id) = line.strip_prefix("top_guid: ") {
            top = Some(id.to_owned());
        } else if let Some(kind) = line.strip_prefix("type: ") {
            leaf = ["'disk'", "'file'"].contains(&kind);
        } else if let Some(id) = line.strip_prefix("guid: ") {
            if std::mem::take(&mut leaf) {
                group.push(id.to_owned());
            }
        } else if line == "is_log: 1" {
            log = true;
        }
    }
    let mut last = (0, None);
    let mut all = BTreeSet::new();
    let (mut txg, mut time, mut place) = (0, None, "");
    for line in shown.lines().map(str::trim) {
        if let Some(n) = line.strip_prefix("Uberblock[") {
            place = n;
        }
        if let Some(n) = line.strip_prefix("txg = ") {
            txg = n.parse().ok()?;
        } else if let Some(at) = line.strip_prefix("timestamp = ") {
            time = at.split(' ').next()?.parse().ok();
            if txg > last.0 {
                last = (txg, time);
            }
        } else if let Some((_, sum)) = line
            .strip_prefix("bp = ")
            .and_then(|l| l.split_once("cksum="))
        {
            all.extend(time.map(|time| (txg, time, sum.to_owned(), place.to_owned())));
        }
    }
    (last.0 > 0).then(|| Label {
        path: String::new(),
        pool: pool.to_owned(),
        guid: guid.to_owned(),
        top: top.unwrap_or_default(),
        group,
        log,
        last: last.0,
        time: last.1,
        all,
    })
}

/// Whether the pool has saved something this device lacks. One that was still
/// being copied to lacks files even if the pool ran on it afterwards.
fn is_older(away: &BTreeMap<String, Away>, label: &Label) -> bool {
    away.get(&label.guid)
        .is_some_and(|a| a.changed.is_some() || a.returned.is_some() || label.last < a.since)
}

/// Whether the pool went on without this device, and it was not used since.
fn is_behind(away: &BTreeMap<String, Away>, label: &Label) -> bool {
    away.get(&label.guid)
        .is_some_and(|a| a.changed.is_none() && label.last < a.since)
}

/// Whether two devices of a group may each have something saved that the other
/// lacks, and then whether that is certain.
///
/// ZFS writes each transaction to all devices of a group that are in use. As
/// long as only one of them goes on after the last one they share, it has the
/// newer state of the same files, however far it is ahead and even if it was
/// still being copied to: ZFS knows what it lacks, and reads that from the
/// others.
fn differ(away: &BTreeMap<String, Away>, a: &Label, b: &Label) -> Option<bool> {
    let shared = a.all.intersection(&b.all).last();
    let shared = shared.map_or(0, |(txg, ..)| *txg);
    let goes_on = |l: &Label| l.all.iter().any(|(txg, ..)| *txg > shared);
    if shared > 0 && !(goes_on(a) && goes_on(b)) {
        return None;
    }
    // What the other one never had, unless a later one has taken its place
    // there. ZFS leaves out numbers, so older ones can still be listed then.
    let own = |l: &Label, other: &Label| -> BTreeSet<u64> {
        let gone = |(txg, _, _, place): &Listed| {
            let mut later = other.all.iter().filter(|(n, ..)| n > txg);
            later.any(|(.., taken)| taken == place)
        };
        let all = l.all.iter().filter(|e| e.0 > shared && !gone(e));
        all.map(|(txg, ..)| *txg).collect()
    };
    let (of_a, of_b) = (own(a, b), own(b, a));
    if !of_a.is_empty() && !of_b.is_empty() {
        // Certain if the same number was given out twice.
        return Some(!of_a.is_disjoint(&of_b));
    }
    (!is_behind(away, a) && !is_behind(away, b)).then_some(false)
}

/// The disks of a group in which one may have changes of its own. ZFS would
/// keep what has the highest transaction and copy over the rest.
fn split(away: &BTreeMap<String, Away>, found: &[(String, Label)]) -> Option<SplitCopies> {
    let known = found
        .iter()
        .filter_map(|(_, l)| Some((l, away.get(&l.guid)?)));
    let (top, certain) = known
        .flat_map(|(l, record)| {
            let others = found.iter().map(|(_, o)| o);
            others
                .filter(move |o| o.top == l.top && o.guid != l.guid)
                .filter_map(move |o| {
                    let changed = record.changed.is_some().then_some(true);
                    Some((&l.top, changed.or_else(|| differ(away, l, o))?))
                })
        })
        .max_by_key(|(_, certain)| *certain)?;
    let mut group: Vec<_> = found.iter().filter(|(_, l)| l.top == *top).collect();
    group.sort_by_key(|(id, l)| (l.last, l.time, id));
    let (shown, newest) = group.last()?;
    // The pool opens only if one that is left may be the newest.
    let older = |only: &dyn Fn(&Label) -> bool| -> Vec<String> {
        let ids = group.iter().filter(|(_, l)| only(l));
        let ids: Vec<_> = ids.map(|(id, _)| id.clone()).collect();
        if ids.len() < group.len() {
            ids
        } else {
            Vec::new()
        }
    };
    let mut disconnect = older(&|l| away.contains_key(&l.guid));
    if disconnect.is_empty() {
        disconnect = older(&|l| is_older(away, l));
    }
    if disconnect.is_empty() && !is_older(away, newest) {
        disconnect = older(&|l| differ(away, l, newest).is_some());
    }
    Some(SplitCopies {
        shown: shown.clone(),
        disconnect,
        certain,
        disks: group
            .iter()
            .rev()
            .map(|(id, l)| SplitCopy {
                disk: id.clone(),
                last_used: l.time,
            })
            .collect(),
    })
}

/// Whether some mirror or RAIDZ group has only older devices left. `silent`
/// is when not every disk has shown what is on it: then each group known to
/// have an older device must have shown a current one.
fn is_held(away: &BTreeMap<String, Away>, labels: &[Label], silent: bool) -> bool {
    let data = || labels.iter().filter(|l| !l.log);
    let groups: BTreeSet<&str> = data().map(|l| l.top.as_str()).collect();
    let older = groups.into_iter().any(|top| {
        let connected = || data().filter(|l| l.top == top);
        connected().all(|l| is_older(away, l) && connected().count() < l.group.len())
    });
    older
        || silent
            && away
                .keys()
                .any(|guid| !labels.iter().any(|l| l.group.contains(guid)))
}

/// The label of each disk of these pools that can be read, with the disk's id.
/// Each disk is asked on its own, even for its name: one that hangs must not
/// keep the others from being seen. One that still hasn't answered an earlier
/// look isn't asked again.
fn labels(pools: &[&ManagedPool]) -> Vec<(String, Label)> {
    static LOOK: Mutex<()> = Mutex::new(());
    static ASKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let asked = || ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    let _one_at_a_time = LOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let wanted: Vec<(String, Vec<String>)> = pools
        .iter()
        .map(|p| (p.pool_guid.clone(), p.disks.clone()))
        .collect();
    let (found, results) = mpsc::channel();
    let names = std::fs::read_dir("/sys/block").into_iter().flatten();
    for name in names.flatten().map(|e| e.file_name()) {
        let name = name.to_string_lossy().into_owned();
        if crate::query::is_virtual_block_device(&name)
            || super::silent::is(&name)
            || !asked().insert(name.clone())
        {
            continue;
        }
        let (found, wanted) = (found.clone(), wanted.clone());
        std::thread::spawn(move || {
            let label = || {
                let id = inventory::passive_one(&name)?.id;
                let (guid, _) = wanted.iter().find(|(_, disks)| disks.contains(&id))?;
                let label = partitions(&name).iter().find_map(|path| {
                    let shown = try_run("zdb", &["-lu", path])?;
                    let mut label = parse(&shown).filter(|l| l.pool == *guid)?;
                    label.path = link(path, &shown)?;
                    Some(label)
                })?;
                Some((id, label))
            };
            let label = label();
            asked().remove(&name);
            let _ = found.send(label);
        });
    }
    drop(found);
    let end = Instant::now() + READ;
    let left = || end.saturating_duration_since(Instant::now());
    std::iter::from_fn(|| results.recv_timeout(left()).ok())
        .flatten()
        .collect()
}

/// The lasting name of a device, by which ZFS will find it at the next start:
/// the one in its label, or any other. While it has none, as for a moment
/// after it is connected, the disk doesn't count as seen.
fn link(device: &str, label: &str) -> Option<String> {
    let (known, passing): (Vec<String>, Vec<String>) = label
        .lines()
        .filter_map(|l| l.trim().strip_prefix("path: '")?.strip_suffix('\''))
        .map(str::to_owned)
        .partition(|l| l.starts_with("/dev/disk/by-id/"));
    let mut links: Vec<String> = std::fs::read_dir("/dev/disk/by-id")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().to_string_lossy().into_owned())
        .collect();
    links.sort();
    let device = std::fs::canonicalize(device).ok()?;
    known
        .into_iter()
        .chain(links)
        .chain(passing)
        .find(|l| std::fs::canonicalize(l).is_ok_and(|l| l == device))
}

/// A disk's partitions, and the disk itself.
fn partitions(disk: &str) -> Vec<String> {
    let folder = format!("/sys/class/block/{disk}");
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("partition").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.push(disk.to_owned());
    names.iter().map(|n| format!("/dev/{n}")).collect()
}

/// Whether something is known about what this pool's disks missed.
fn is_known(durable: &Durable, pool: &ManagedPool) -> bool {
    pool.kind == PoolKind::Zfs
        && !pool.pool_guid.is_empty()
        && durable.away.values().any(|a| a.pool == pool.name)
}

/// Whether a closed pool must stay closed because the connected disks only
/// have an older copy. `None` also when nothing about it is known.
pub fn check(durable: &Durable, pool: &ManagedPool) -> Option<Older> {
    is_known(durable, pool)
        .then(|| judge(durable, pool, labels(&[pool])))
        .flatten()
}

fn judge(durable: &Durable, pool: &ManagedPool, found: Vec<(String, Label)>) -> Option<Older> {
    let mut found = found;
    found.retain(|(_, label)| label.pool == pool.pool_guid);
    let away: BTreeMap<String, Away> = durable
        .away
        .iter()
        .filter(|(_, a)| a.pool == pool.name)
        // What a replaced disk has of its own is not part of the pool.
        .filter(|(_, a)| a.changed.as_ref().is_none_or(|id| pool.disks.contains(id)))
        .map(|(guid, a)| (guid.clone(), a.clone()))
        .collect();
    let disks: Vec<String> = pool
        .disks
        .iter()
        .filter(|id| !found.iter().any(|(found, _)| found == *id))
        .cloned()
        .collect();
    let split = split(&away, &found);
    let labels: Vec<Label> = found.into_iter().map(|(_, label)| label).collect();
    (split.is_some() || is_held(&away, &labels, !disks.is_empty())).then(|| Older {
        disks,
        time: labels
            .iter()
            .filter_map(|l| {
                let record = away.get(&l.guid)?;
                // The label of a disk that was still being brought up to date
                // is newer than its files.
                l.time.min(record.time).or(l.time).or(record.time)
            })
            .min(),
        split,
    })
}

/// What became of a pool that was to be opened.
pub enum Opening {
    /// Nothing is known of what its disks missed: it is opened as any other.
    Unknown,
    /// It is open, and nothing is mounted yet.
    Open,
    Closed(Older),
}

/// Opens a pool of which something is known, from exactly the disks that show
/// its newest copy.
pub fn open(state: &StateFiles, pool: &ManagedPool) -> Result<Opening, Refusal> {
    let durable = state.durable_checked()?;
    if !is_known(&durable, pool) {
        return Ok(Opening::Unknown);
    }
    open_found(state, &durable, pool, labels(&[pool]))
}

fn open_found(
    state: &StateFiles,
    durable: &Durable,
    pool: &ManagedPool,
    mut found: Vec<(String, Label)>,
) -> Result<Opening, Refusal> {
    found.retain(|(_, l)| l.pool == pool.pool_guid);
    if let Some(older) = judge(durable, pool, found.clone()) {
        return Ok(Opening::Closed(older));
    }
    // Without a disk to look at, ZFS would look at all of them.
    if found.is_empty() {
        return Err(Refusal(
            "missing-member",
            "none of its disks answers".into(),
        ));
    }
    note_returned(state, durable, &found)?;
    // Without one of these ZFS would go on with an older one.
    let newest: Vec<&(String, Label)> = found
        .iter()
        .filter(|(_, l)| {
            let mut group = found.iter().filter(|(_, o)| o.top == l.top);
            !is_older(&durable.away, l) || group.all(|(_, o)| o.last <= l.last)
        })
        .collect();
    let closed = |missing: &dyn Fn(&Label) -> bool| {
        let disks: Vec<String> = newest
            .iter()
            .filter(|(_, l)| missing(l))
            .map(|(id, _)| id.clone())
            .collect();
        (!disks.is_empty()).then_some(Opening::Closed(Older {
            disks,
            time: None,
            split: None,
        }))
    };
    super::silent::hide();
    let mut args = vec!["import"];
    for (_, label) in &found {
        args.extend(["-d", &label.path]);
    }
    let offered = run("missing-member", "zpool", &args)?;
    if let Some(closed) = closed(&|l| !is_offered(&offered, l)) {
        return Ok(closed);
    }
    args.extend(["-N", &pool.pool_guid]);
    run("missing-member", "zpool", &args)?;
    let used = super::zfs_return::used(pool);
    if let Some(closed) = closed(&|l| !used.contains(&l.guid)) {
        let _ = run("pool-busy", "zpool", &["export", &pool.name])
            .or_else(|_| run("pool-busy", "zpool", &["export", "-f", &pool.name]))?;
        return Ok(closed);
    }
    Ok(Opening::Open)
}

/// Whether `zpool import` lists this device as one it would use.
fn is_offered(shown: &str, label: &Label) -> bool {
    let name = label.path.rsplit('/').next().unwrap_or_default();
    // It leaves out the partition.
    let whole = name.rsplit_once("-part").map_or_else(
        || {
            let disk = name.trim_end_matches(|c: char| c.is_ascii_digit());
            disk.strip_suffix('p').unwrap_or(disk)
        },
        |(disk, _)| disk,
    );
    shown.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next().is_some_and(|w| w == name || w == whole) && words.next() == Some("ONLINE")
    })
}

/// Notes the older disks that will be used again, before they are: then their
/// labels no longer show that they lack something.
fn note_returned(
    state: &StateFiles,
    durable: &Durable,
    found: &[(String, Label)],
) -> Result<(), Refusal> {
    let labels: Vec<&Label> = found.iter().map(|(_, l)| l).collect();
    let joins =
        |guid: &String, a: &Away| a.returned.is_none() && labels.iter().any(|l| l.guid == *guid);
    if durable.away.iter().any(|(guid, a)| joins(guid, a)) {
        let newest = labels.iter().map(|l| l.last).max();
        state.update_durable(|s| {
            for (guid, a) in &mut s.away {
                // One that is there alone is what the pool goes on with.
                let alone = labels
                    .iter()
                    .all(|l| l.guid == *guid || !l.group.contains(guid));
                if joins(guid, a) && !alone {
                    a.returned = newest;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Opens a pool without mounting anything, but never from an older copy.
/// `import` is for a pool of which nothing is known, and gets where to look
/// for its disks if not everywhere.
pub fn open_or(
    state: &StateFiles,
    pool: &ManagedPool,
    import: impl FnOnce(&[String]) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    match open(state, pool)? {
        Opening::Unknown => {
            let silent = super::silent::disks();
            if silent.is_empty() {
                return import(&[]);
            }
            if super::silent::holds(pool, &super::silent::answering()) {
                return Err(Refusal(
                    "missing-member",
                    format!("{} waits for a disk that doesn't answer", pool.name),
                ));
            }
            super::silent::hide();
            import(&super::silent::import_from(&silent))
        }
        Opening::Open => Ok(()),
        Opening::Closed(_) => Err(Refusal(
            "pool-fenced",
            format!(
                "{} is closed because the connected copy may be an older one; Pools says what to do",
                pool.name
            ),
        )),
    }
}

/// The ids of the pools that ZFS must not open at boot: those of which
/// something is known, which only [`open_at_boot`] opens, and those with a
/// disk that doesn't answer, which the service opens later.
pub fn not_at_boot(state: &StateFiles) -> Result<Vec<String>, Refusal> {
    let durable = state.durable_checked()?;
    super::silent::look_at_boot();
    let answering = super::silent::answering();
    let mut ids = Vec::new();
    for pool in durable.pools.iter().filter(|p| p.kind == PoolKind::Zfs) {
        let silent = super::silent::holds(pool, &answering);
        if silent {
            eprintln!("{} waits for a disk that doesn't answer", pool.name);
        }
        if silent || is_known(&durable, pool) {
            ids.push(pool.pool_guid.clone());
        }
    }
    Ok(ids)
}

/// Opens those pools whose newest copy is connected. The others are tried again
/// once the service runs.
pub fn open_at_boot(state: &StateFiles) -> Result<(), Refusal> {
    let durable = state.durable_checked()?;
    let known = durable.pools.iter().filter(|pool| is_known(&durable, pool));
    let pools: Vec<&ManagedPool> = known.collect();
    let labels = labels(&pools);
    for pool in pools {
        let name = &pool.name;
        match open_found(state, &durable, pool, labels.clone()) {
            Ok(Opening::Closed(Older { split: Some(_), .. })) => {
                println!("{name} stays closed: its disks may each have changes of their own");
            }
            Ok(Opening::Closed(_)) => println!("{name} stays closed: its newest copy was not seen"),
            Ok(_) => println!("{name} is open"),
            Err(e) => println!("{name} stays closed: {}", e.1),
        }
    }
    Ok(())
}

/// Notes why a pool stays closed.
pub fn hold(state: &StateFiles, pool: &ManagedPool, older: &Older) {
    let reason = if older.split.is_some() {
        BOTH.to_owned()
    } else {
        format!("{OLDER}:{}", older.disks.join(","))
    };
    let runtime = state.runtime();
    if runtime.locked_pools.get(&pool.name) == Some(&reason)
        && runtime.last_change.get(&pool.name).copied() == older.time
        && runtime.split.get(&pool.name) == older.split.as_ref()
    {
        return;
    }
    tracing::warn!(
        pool = pool.name,
        "a pool stays closed: its newest copy may not be connected, or its disks differ"
    );
    let _ = state.update_runtime(|r| {
        r.locked_pools.insert(pool.name.clone(), reason);
        r.last_change.remove(&pool.name);
        r.split.remove(&pool.name);
        r.split
            .extend(older.split.clone().map(|split| (pool.name.clone(), split)));
        r.last_change
            .extend(older.time.map(|time| (pool.name.clone(), time)));
        Ok(())
    });
}

/// Takes back what [`hold`] noted for a pool that is open now, or has no disk
/// left.
pub fn release(state: &StateFiles, pool: &str) {
    let held = |r: Option<&String>| r.is_some_and(|r| r.starts_with(OLDER));
    if held(state.runtime().locked_pools.get(pool)) {
        let _ = state.update_runtime(|r| {
            if held(r.locked_pools.get(pool)) {
                r.locked_pools.remove(pool);
                r.split.remove(pool);
            }
            Ok(())
        });
    }
}

pub fn is_open(pool: &str) -> bool {
    try_run("zpool", &["list", "-H", "-o", "name", pool]).is_some()
}

pub fn plan_read_only(state: &StateFiles, pool: &ManagedPool) -> Result<Value, Refusal> {
    let older = check(&state.durable_checked()?, pool)
        .filter(|_| !is_open(&pool.name))
        .ok_or_else(|| not_older(pool))?;
    Ok(json!({
        "pool": pool.name,
        "readOnly": "open",
        "older": older.split.is_none(),
        "lastChange": older.time,
        "stepIds": ["open-read-only"],
    }))
}

fn not_older(pool: &ManagedPool) -> Refusal {
    Refusal(
        "plan-stale",
        format!("{} isn't closed because of an older copy", pool.name),
    )
}

/// Opens an older copy so that its files can be read. Nothing is written to
/// the disks, and ZFS doesn't list the pool among those it opens at boot.
pub fn open_read_only(
    state: &StateFiles,
    pool: &ManagedPool,
    secret: Option<&LockedString>,
) -> Result<(), Refusal> {
    let key = format!("{}/unlock", pool.name);
    if health::pool_busy(&pool.name) || !health::claim(&key) {
        return Err(Refusal(
            "operation-running",
            format!("{} is busy", pool.name),
        ));
    }
    let opened = import_read_only(state, pool, secret);
    health::release(&key);
    opened?;
    super::shares::sync_runtime_exports(state)
}

fn import_read_only(
    state: &StateFiles,
    pool: &ManagedPool,
    secret: Option<&LockedString>,
) -> Result<(), Refusal> {
    if pool.encrypted && secret.is_none() {
        return Err(Refusal(
            "manual-unlock-required",
            format!("{} is encrypted and needs its key", pool.name),
        ));
    }
    let older = check(&state.durable_checked()?, pool)
        .filter(|_| !is_open(&pool.name))
        .ok_or_else(|| not_older(pool))?;
    super::silent::hide();
    let from = super::silent::import_from(&super::silent::disks());
    let mut args = vec!["import", "-N", "-o", "readonly=on", "-o", "cachefile=none"];
    args.extend(from.iter().map(String::as_str));
    args.push(&pool.pool_guid);
    run("mount-failed", "zpool", &args)?;
    let opened = state
        .update_runtime(|r| {
            r.locked_pools
                .insert(pool.name.clone(), READ_ONLY.to_owned());
            Ok(())
        })
        .and_then(|()| match secret {
            Some(secret) if pool.encrypted => pool_crypto::open_zfs_to_read(pool, secret),
            _ => pool_crypto::mount_zfs_pool_datasets(&pool.name, &pool.datasets),
        });
    if opened.is_err() {
        let _ = try_run("zpool", &["export", &pool.name]);
        hold(state, pool, &older);
    }
    opened
}

/// Closes a pool that is open read-only, and opens it normally when its newer
/// disk is connected again.
pub fn close_read_only(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let key = format!("{}/unlock", pool.name);
    if health::pool_busy(&pool.name) || !health::claim(&key) {
        return Err(Refusal(
            "operation-running",
            format!("{} is busy", pool.name),
        ));
    }
    let closed = export(state, pool);
    health::release(&key);
    closed?;
    super::pools::reconnect(state);
    Ok(())
}

fn export(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let fence = |reason: &str| {
        state.update_runtime(|r| {
            r.locked_pools.insert(pool.name.clone(), reason.to_owned());
            Ok(())
        })
    };
    fence(OLDER)?;
    super::shares::sync_runtime_exports(state)?;
    let mut tries = 0;
    let closed = loop {
        match run("pool-busy", "zpool", &["export", &pool.name]) {
            Err(_) if tries < 5 => {
                tries += 1;
                std::thread::sleep(Duration::from_secs(1));
            }
            result => break result,
        }
    };
    if closed.is_err() && is_open(&pool.name) {
        fence(READ_ONLY)?;
        super::shares::sync_runtime_exports(state)?;
        return Err(Refusal(
            "pool-busy",
            format!("{} is still in use; close what uses it", pool.name),
        ));
    }
    match check(&state.durable(), pool) {
        Some(older) => hold(state, pool, &older),
        None => release(state, &pool.name),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(guid: &str, top: &str, group: &[&str], last: u64) -> Label {
        Label {
            path: String::new(),
            pool: "1".into(),
            guid: guid.into(),
            top: top.into(),
            group: group.iter().map(|g| (*g).to_owned()).collect(),
            log: false,
            last,
            time: Some(5),
            all: [listed(last, 5, "x")].into(),
        }
    }

    fn listed(txg: u64, time: i64, sum: &str) -> Listed {
        (txg, time, sum.to_owned(), format!("{}]", txg % 32))
    }

    #[test]
    fn a_pool_stays_closed_only_while_all_it_has_is_older() {
        let shown = "------\nLABEL 0\n------\n    name: 'tank'\n    pool_guid: 1\n    top_guid: 9\n    guid: 11\n    vdev_tree:\n        type: 'mirror'\n        id: 0\n        guid: 9\n        is_log: 0\n        children[0]:\n            type: 'disk'\n            guid: 11\n        children[1]:\n            type: 'disk'\n            guid: 12\n    Uberblock[20]\n\ttxg = 20\n\ttimestamp = 5 UTC = x\n\tbp = DVA[0]=<0:1:2> cksum=x\n    Uberblock[19]\n\ttxg = 19\n\ttimestamp = 4 UTC = x\n\tbp = DVA[0]=<0:3:4> cksum=y\n";
        let pair = ["11", "12"];
        assert_eq!(
            parse(shown),
            Some(Label {
                all: [listed(19, 4, "y"), listed(20, 5, "x")].into(),
                ..label("11", "9", &pair, 20)
            })
        );

        let away = |since, back: bool| Away {
            pool: "tank".into(),
            since,
            lacks: since,
            time: None,
            returned: back.then_some(since),
            changed: None,
        };
        let held = |records: &[(&str, Away)], labels: &[Label]| {
            let records = records.iter().map(|(g, a)| ((*g).to_owned(), a.clone()));
            is_held(&records.collect(), labels, labels.len() < 2)
        };
        let (a, b) = (
            |n| label("11", "9", &pair, n),
            |n| label("12", "9", &pair, n),
        );
        let missed = [("12", away(30, false))];
        assert!(held(&missed, &[b(20)]));
        assert!(!held(&missed, &[a(40)]));
        assert!(!held(&missed, &[a(40), b(20)]));
        assert!(!held(&[], &[b(20)]));
        // Its label disagrees with the record.
        assert!(!held(&missed, &[b(40)]));
        // Still being copied to when the other one went.
        assert!(held(&[("12", away(30, true))], &[b(40)]));
        let both = [("12", away(30, true)), ("11", away(50, false))];
        assert!(held(&both, &[b(60)]));
        assert!(held(&both, &[a(40)]));
        assert!(!held(&both, &[a(40), b(60)]));
        // No clear answer from either.
        assert!(held(&missed, &[]));
        // A second group is current, and this one hasn't answered.
        assert!(held(&missed, &[label("21", "8", &["21", "22"], 40)]));
        // Which transactions the two list, and what they say is in them.
        let lists = |records: &[(&str, Away)], a_: &[(u64, &str)], b_: &[(u64, &str)]| {
            let disk = |id: &str, guid: &str, all: &[(u64, &str)]| {
                let all = all.iter().map(|(txg, sum)| listed(*txg, 5, sum));
                let all: BTreeSet<_> = all.collect();
                let last = all.last().map_or(0, |(txg, ..)| *txg);
                let label = label(guid, "9", &pair, last);
                (id.to_owned(), Label { all, ..label })
            };
            let records = records.iter().map(|(g, a)| ((*g).to_owned(), a.clone()));
            split(
                &records.collect(),
                &[disk("a", "11", a_), disk("b", "12", b_)],
            )
            .map(|s| (s.certain, s.shown, s.disconnect.join(",")))
        };
        let both = |certain, shown: &str| Some((certain, shown.to_owned(), "b".to_owned()));
        let returned = [("12", away(30, true))];
        // The current one went while the other was still being copied to.
        let shared = [(93, "p"), (98, "q")];
        let further = [&shared[..], &[(99, "r"), (100, "s"), (101, "t")]].concat();
        assert_eq!(lists(&returned, &shared, &further), None);
        assert_eq!(lists(&returned, &further, &shared), None);
        // Each was used without the other, if only for a moment.
        let alone = [&shared[..], &[(99, "u")]].concat();
        assert_eq!(lists(&returned, &further, &alone), both(true, "a"));
        assert_eq!(lists(&missed, &further, &alone), both(true, "a"));
        // Both were away before.
        let known = [("11", away(30, false)), ("12", away(30, false))];
        assert_eq!(lists(&known, &further, &alone), both(true, "a"));
        // Numbers can be left out, and the record can be a little late.
        let (late, other) = (
            [("12", away(110, false))],
            [&shared[..], &[(103, "u")]].concat(),
        );
        assert_eq!(lists(&late, &further, &other), both(false, "b"));
        assert_eq!(lists(&late, &further, &shared), None);
        // 131 took the place of 99, which the older one still lists.
        let (gone, last) = (
            [shared[0], shared[1], (131, "v")],
            [&shared[..], &[(99, "r")]].concat(),
        );
        assert_eq!(lists(&late, &gone, &last), None);
        assert_eq!(lists(&returned, &gone, &last), both(false, "a"));
        // What they share is no longer listed: only the record can tell.
        let later: Vec<_> = (440..472).map(|txg| (txg, "v")).collect();
        assert_eq!(lists(&returned, &shared, &later), both(false, "b"));
        assert_eq!(lists(&missed, &shared, &later), both(false, "b"));
        assert_eq!(lists(&[("12", away(200, false))], &later, &shared), None);
        // Not every transaction is written to each group.
        let groups = [
            ("a".to_owned(), b(98)),
            ("b".to_owned(), label("21", "8", &["21"], 99)),
        ];
        assert!(split(&returned.map(|(g, a)| (g.to_owned(), a)).into(), &groups).is_none());
        // A second group is current, this one isn't.
        assert!(held(&missed, &[label("21", "8", &["21", "22"], 40), b(20)]));
    }
}
