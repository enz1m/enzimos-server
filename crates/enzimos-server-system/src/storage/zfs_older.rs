//! Keeps a ZFS pool closed while only older copies of it are connected.
//!
//! ZFS opens a mirror or RAIDZ from the disks it finds and can't know that one
//! that isn't there has newer files. Saving to the older copy would leave two
//! different pools, and ZFS drops one of them once all disks are back. The
//! server remembers which devices missed something, see [`super::zfs_return`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use enzimos_server_protocol::PoolKind;
use serde_json::{Value, json};

use super::encryption::LockedString;
use super::mirror::READ_ONLY;
use super::state::{Away, Durable, ManagedPool, StateFiles};
use super::{health, inventory, pool_crypto, run, try_run};
use crate::operation::Refusal;

/// Closed: only older copies are connected. The ids of the pool's other disks
/// follow a colon.
pub const OLDER: &str = "older-copy";

/// How long a disk may take to show what is on it. A failing one can take
/// minutes, and then counts as not connected.
const READ: Duration = Duration::from_secs(10);

/// Why a pool isn't opened.
pub struct Older {
    /// Its disks that aren't connected or can't be read.
    pub disks: Vec<String>,
    /// When something was last saved on the connected ones.
    pub time: Option<i64>,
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
    /// Its newest transaction, and when that was.
    last: u64,
    time: Option<i64>,
}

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
    let mut txg = 0;
    for line in shown.lines().map(str::trim) {
        if let Some(n) = line.strip_prefix("txg = ") {
            txg = n.parse().ok()?;
        } else if let Some(time) = line.strip_prefix("timestamp = ")
            && txg > last.0
        {
            last = (txg, time.split(' ').next()?.parse().ok());
        }
    }
    (last.0 > 0).then(|| Label {
        pool: pool.to_owned(),
        guid: guid.to_owned(),
        top: top.unwrap_or_default(),
        group,
        log,
        last: last.0,
        time: last.1,
    })
}

/// Whether the pool has saved something this device lacks. One that was still
/// being copied to lacks files even if the pool ran on it afterwards.
fn is_older(away: &BTreeMap<String, Away>, label: &Label) -> bool {
    away.get(&label.guid)
        .is_some_and(|a| a.changed.is_some() || a.returned.is_some() || label.last < a.since)
}

/// Whether some mirror or RAIDZ group has only older devices left.
fn is_held(away: &BTreeMap<String, Away>, labels: &[Label]) -> bool {
    let data = || labels.iter().filter(|l| !l.log);
    let groups: BTreeSet<&str> = data().map(|l| l.top.as_str()).collect();
    groups.into_iter().any(|top| {
        let connected = || data().filter(|l| l.top == top);
        connected().all(|l| is_older(away, l) && connected().count() < l.group.len())
    })
}

/// The label of each disk of these pools that can be read, with the disk's id.
/// All disks are asked at once, so that one limit holds for all pools.
fn labels(pools: &[&ManagedPool]) -> Vec<(String, Label)> {
    let (found, results) = mpsc::channel();
    for disk in inventory::passive() {
        let Some(pool) = pools.iter().find(|p| p.disks.contains(&disk.id)) else {
            continue;
        };
        let (found, guid) = (found.clone(), pool.pool_guid.clone());
        std::thread::spawn(move || {
            let label = partitions(&disk.name).iter().find_map(|path| {
                parse(&try_run("zdb", &["-lu", path])?).filter(|l| l.pool == guid)
            });
            let _ = found.send(label.map(|label| (disk.id, label)));
        });
    }
    drop(found);
    let end = Instant::now() + READ;
    let left = || end.saturating_duration_since(Instant::now());
    std::iter::from_fn(|| results.recv_timeout(left()).ok())
        .flatten()
        .collect()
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
    let (ids, labels): (Vec<_>, Vec<_>) = found
        .into_iter()
        .filter(|(_, label)| label.pool == pool.pool_guid)
        .unzip();
    is_held(&durable.away, &labels).then(|| Older {
        disks: pool
            .disks
            .iter()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect(),
        time: labels
            .iter()
            .filter_map(|l| {
                let record = durable.away.get(&l.guid)?;
                // The label of a disk that was still being brought up to date
                // is newer than its files.
                l.time.min(record.time).or(l.time).or(record.time)
            })
            .min(),
    })
}

/// Refuses to open a pool from an older copy.
pub fn guard(durable: &Durable, pool: &ManagedPool) -> Result<(), Refusal> {
    match check(durable, pool) {
        None => Ok(()),
        Some(_) => Err(Refusal(
            "pool-fenced",
            format!(
                "{} is closed because the connected copy may be an older one; Pools says what to do",
                pool.name
            ),
        )),
    }
}

/// The ids of the pools that must stay closed at boot, before ZFS opens any.
pub fn held_at_boot(state: &StateFiles) -> Result<Vec<String>, Refusal> {
    let durable = state.durable_checked()?;
    let pools: Vec<&ManagedPool> = durable
        .pools
        .iter()
        .filter(|pool| is_known(&durable, pool))
        .collect();
    let labels = labels(&pools);
    Ok(pools
        .iter()
        .filter(|pool| judge(&durable, pool, labels.clone()).is_some())
        .map(|pool| pool.pool_guid.clone())
        .collect())
}

/// Notes why a pool stays closed.
pub fn hold(state: &StateFiles, pool: &ManagedPool, older: &Older) {
    let reason = format!("{OLDER}:{}", older.disks.join(","));
    let runtime = state.runtime();
    if runtime.locked_pools.get(&pool.name) == Some(&reason)
        && runtime.last_change.get(&pool.name).copied() == older.time
    {
        return;
    }
    tracing::warn!(
        pool = pool.name,
        "a pool stays closed: the connected disks have an older copy"
    );
    let _ = state.update_runtime(|r| {
        r.locked_pools.insert(pool.name.clone(), reason);
        r.last_change.remove(&pool.name);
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
        "older": true,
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
    run(
        "mount-failed",
        "zpool",
        &[
            "import",
            "-N",
            "-o",
            "readonly=on",
            "-o",
            "cachefile=none",
            "-d",
            "/dev/disk/by-id",
            &pool.pool_guid,
        ],
    )?;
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
            pool: "1".into(),
            guid: guid.into(),
            top: top.into(),
            group: group.iter().map(|g| (*g).to_owned()).collect(),
            log: false,
            last,
            time: Some(5),
        }
    }

    #[test]
    fn a_pool_stays_closed_only_while_all_it_has_is_older() {
        let shown = "------\nLABEL 0\n------\n    name: 'tank'\n    pool_guid: 1\n    top_guid: 9\n    guid: 11\n    vdev_tree:\n        type: 'mirror'\n        id: 0\n        guid: 9\n        is_log: 0\n        children[0]:\n            type: 'disk'\n            guid: 11\n        children[1]:\n            type: 'disk'\n            guid: 12\n    Uberblock[0]\n\ttxg = 20\n\ttimestamp = 5 UTC = x\n    Uberblock[1]\n\ttxg = 19\n\ttimestamp = 4 UTC = x\n";
        let pair = ["11", "12"];
        assert_eq!(parse(shown), Some(label("11", "9", &pair, 20)));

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
            is_held(&records.collect(), labels)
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
        // A second group is current, this one isn't.
        assert!(held(&missed, &[label("21", "8", &["21", "22"], 40), b(20)]));
    }
}
