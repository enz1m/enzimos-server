//! Brings reconnected disks of open ZFS pools back online and tracks missed transactions.

use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::state::{Away, Durable, ManagedPool, StateFiles};
use super::{run, try_run};
use enzimos_server_protocol::{PoolKind, SecondCopy};

/// After this many tries in vain a disk stays out until the pool is healthy or
/// the service starts again.
const TRIES: u8 = 3;

/// How often each device was brought online since it was last in use.
static TRIED: LazyLock<Mutex<BTreeMap<String, u8>>> = LazyLock::new(Mutex::default);
/// Pools that got a disk back, until ZFS says that it copies what the disk
/// missed.
static STARTING: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

/// How long after a device is in use again ZFS may take to start copying what
/// it missed.
const COPY_STARTS: Duration = Duration::from_secs(60);

/// Since when devices were found complete at every look.
static COMPLETE: LazyLock<Mutex<BTreeMap<String, Instant>>> = LazyLock::new(Mutex::default);
/// Devices of which the last full check found errors it couldn't repair.
static FAILED: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

/// Whether a disk of the pool still misses data, though ZFS may call the pool
/// online already.
pub fn catching_up(durable: &Durable, pool: &ManagedPool, activity: Option<&str>) -> bool {
    STARTING.lock().is_ok_and(|s| s.contains(&pool.name))
        || second_copy(durable, pool).is_some()
        || super::health::redundant(pool)
            && !super::health::pool_busy(&pool.name)
            && activity.is_some_and(|a| a.starts_with("resilver"))
}

/// What is known of a pool with a disk that is in use again and isn't shown to
/// have everything.
pub fn second_copy(durable: &Durable, pool: &ManagedPool) -> Option<SecondCopy> {
    let complete = COMPLETE.lock().map(|c| c.clone()).unwrap_or_default();
    let failed = FAILED.lock().map(|f| f.clone()).unwrap_or_default();
    let mut unproven = durable
        .away
        .iter()
        .filter(|(guid, a)| {
            a.pool == pool.name && a.returned.is_some() && !complete.contains_key(*guid)
        })
        .peekable();
    unproven.peek()?;
    Some(if unproven.any(|(guid, _)| failed.contains(guid)) {
        SecondCopy::Failed
    } else {
        SecondCopy::Updating
    })
}

/// Brings returned disks of open pools online, and remembers which devices
/// miss something.
pub fn look(state: &StateFiles) {
    for pool in &state.durable().pools {
        if pool.kind != PoolKind::Zfs || !super::health::redundant(pool) {
            continue;
        }
        let Some(shown) = try_run(
            "zpool",
            &[
                "get",
                "-H",
                "-o",
                "property,value",
                "health,guid,readonly",
                &pool.name,
            ],
        ) else {
            continue;
        };
        let get = |property: &str| {
            shown
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .find(|(name, _)| *name == property)
                .map(|(_, value)| value.trim())
        };
        // Open read-only, nothing is saved that a disk could miss.
        if get("readonly") != Some("off") || get("guid") != Some(&pool.pool_guid) {
            continue;
        }
        match get("health") {
            Some("ONLINE") => {
                if let Ok(mut tried) = TRIED.lock() {
                    tried.retain(|key, _| !key.starts_with(&format!("{}/", pool.name)));
                }
                if !state.durable().away.values().any(|a| a.pool == pool.name) {
                    continue;
                }
            }
            Some("DEGRADED") => {}
            _ => continue,
        }
        let Some((devices, idle)) = devices(pool) else {
            continue;
        };
        let needs_check = forget_complete(state, pool, &devices, idle);
        for device in devices.iter().filter(|d| !d.used) {
            note(state, pool, device, &devices);
        }
        if super::health::pool_busy(&pool.name) {
            continue;
        }
        for device in devices.iter().filter(|d| d.missing) {
            if let Some(disk) = connected(pool, &pool.pool_guid, device) {
                bring_back(state, pool, &pool.pool_guid, device, &devices, disk);
            }
        }
        if needs_check {
            tracing::info!(pool = pool.name, "a copy broke off, checking everything");
            if let Err(e) = run("command-failed", "zpool", &["scrub", &pool.name]) {
                tracing::warn!(pool = pool.name, e = %e.1, "the check can't start");
            }
        }
    }
}

/// Forgets what devices missed once they are shown to have had all of it for a
/// while, as ZFS may start copying later. Returns whether only a full check
/// can show that.
fn forget_complete(state: &StateFiles, pool: &ManagedPool, devices: &[Device], idle: bool) -> bool {
    let mut away = state.durable().away;
    let Ok(mut complete) = COMPLETE.lock() else {
        return false;
    };
    let history =
        LazyCell::new(|| try_run("zpool", &["history", "-i", &pool.name]).unwrap_or_default());
    let mut needs_check = false;
    away.retain(|guid, a| {
        if a.pool != pool.name {
            return true;
        }
        let Some(device) = devices.iter().find(|d| d.guid == *guid) else {
            // What a replaced disk has of its own stays known until it is
            // erased.
            return a
                .changed
                .as_ref()
                .is_some_and(|id| !pool.disks.contains(id));
        };
        if device.used {
            // Started with only this disk, the pool is what is on it.
            a.changed = None;
        }
        let joined = device.is_joined(devices);
        if joined && let Ok(mut tried) = TRIED.lock() {
            tried.remove(&format!("{}/{guid}", pool.name));
        }
        if joined && a.returned.is_none() {
            a.returned = Some(transaction(pool).unwrap_or(u64::MAX));
        }
        // Also when it runs alone by now: it has everything then.
        let copy = if idle && device.used {
            copied(&history, a.lacks, a.returned.unwrap_or(u64::MAX))
        } else {
            Copied::Open
        };
        needs_check |= joined && copy == Copied::Broken;
        if let Ok(mut failed) = FAILED.lock() {
            if copy == Copied::Failed {
                failed.insert(guid.clone());
            } else {
                failed.remove(guid);
            }
        }
        if copy != Copied::Complete {
            complete.remove(guid);
            return true;
        }
        if !complete.contains_key(guid) && !copy_rest(pool) {
            return true;
        }
        let first = *complete.entry(guid.clone()).or_insert_with(Instant::now);
        if first.elapsed() < COPY_STARTS {
            return true;
        }
        complete.remove(guid);
        false
    });
    drop(complete);
    if away != state.durable().away {
        keep(state.update_durable(|s| {
            s.away.retain(|guid, _| away.contains_key(guid));
            for (guid, now) in &mut s.away {
                now.clone_from(&away[guid]);
            }
            Ok(())
        }));
    }
    needs_check
}

/// Lets ZFS copy what it knows a device in use still lacks, such as after a
/// failed write. It does nothing if that is nothing.
fn copy_rest(pool: &ManagedPool) -> bool {
    let feature = ["get", "-H", "-o", "value", "feature@resilver_defer"];
    run("command-failed", "zpool", &["resilver", &pool.name]).is_ok()
        // An old pool can't be asked.
        || try_run("zpool", &[&feature[..], &[&pool.name]].concat())
            .is_some_and(|v| v.trim() == "disabled")
}

/// What a pool's history shows about a device that was away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Copied {
    /// Still copying or checking.
    Open,
    /// The last full check found errors it couldn't repair.
    Failed,
    Complete,
    // ZFS clears missed-data tracking after an errored resilver and calls the device healthy on the next one.
    Broken,
}

// Verifies from `zpool history -i` that every resilver since `back` finished error-free without reopen, or a later scrub did.
fn copied(history: &str, lacks: u64, back: u64) -> Copied {
    let mut shown = Copied::Broken;
    let mut known = false;
    let mut broken = false;
    // Whether the running one is a check, and when it started.
    let mut scan: Option<(bool, u64)> = None;
    for line in history.lines() {
        let Some((txg, event)) = line
            .split_once("[txg:")
            .and_then(|(_, l)| l.split_once("] "))
            .and_then(|(txg, event)| Some((txg.parse::<u64>().ok()?, event)))
        else {
            continue;
        };
        known |= txg <= lacks;
        if txg < lacks {
            continue;
        }
        if event.starts_with("scan setup") {
            broken |= scan.is_some_and(|(check, _)| !check);
            // A check covers only what ZFS knows to be missing, if anything is.
            let full = event.contains("mintxg=0 ");
            scan = Some((event.contains("func=1 "), if full { txg } else { 0 }));
            shown = Copied::Open;
        } else if event.starts_with("scan ") {
            let clean = event.starts_with("scan done") && event.ends_with("errors=0");
            shown = match scan.take() {
                Some((true, start)) if start >= back => {
                    if clean {
                        (known, broken) = (true, false);
                        Copied::Complete
                    } else if event.starts_with("scan done") {
                        broken = true;
                        Copied::Failed
                    } else {
                        Copied::Broken
                    }
                }
                Some((false, _)) if clean => Copied::Complete,
                Some((true, _)) => Copied::Broken,
                _ => {
                    broken = true;
                    Copied::Broken
                }
            };
        } else if event.starts_with("open pool") {
            broken |= scan.is_some_and(|(check, _)| !check);
        }
    }
    if shown == Copied::Complete && (broken || !known) {
        return Copied::Broken;
    }
    shown
}

/// The transaction an open pool is at.
fn transaction(pool: &ManagedPool) -> Option<u64> {
    try_run("cat", &[&format!("/proc/spl/kstat/zfs/{}/txgs", pool.name)])
        .and_then(|s| s.lines().last()?.split_whitespace().next()?.parse().ok())
}

/// A device of an open pool, from `zpool status`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Device {
    guid: String,
    /// The mirror or RAIDZ group it is in.
    group: String,
    path: String,
    used: bool,
    /// Not there, and not being replaced: it can be used again.
    missing: bool,
    /// It was in use when the pool was opened.
    dropped: bool,
}

impl Device {
    /// Whether it is in use together with another one of its group, and so
    /// can't have changes of its own.
    fn is_joined(&self, devices: &[Device]) -> bool {
        self.used
            && devices
                .iter()
                .any(|d| d.used && d.group == self.group && d.guid != self.guid)
    }
}

fn devices(pool: &ManagedPool) -> Option<(Vec<Device>, bool)> {
    let status = |flag| try_run("zpool", &["status", flag, &pool.name]);
    let by_path = status("-P")?;
    let devices = devices_in(&by_path, &status("-g")?);
    (!devices.is_empty()).then(|| (devices, idle(&by_path)))
}

/// The devices an open pool uses.
pub(super) fn used(pool: &ManagedPool) -> BTreeSet<String> {
    devices(pool)
        .into_iter()
        .flat_map(|(all, _)| all)
        .filter(|d| d.used)
        .map(|d| d.guid)
        .collect()
}

fn idle(status: &str) -> bool {
    status.lines().map(str::trim).all(|l| {
        !l.ends_with("resilvering)")
            && !l.ends_with("resilver)")
            && !(l.starts_with("scan: ") && (l.contains(" in progress") || l.contains(" paused ")))
    })
}

/// The devices that hold a pool's data, from `zpool status -P` and `-g`.
fn devices_in(by_path: &str, by_guid: &str) -> Vec<Device> {
    let rows = |status: &str| -> Vec<(usize, Vec<String>)> {
        status
            .lines()
            .skip_while(|l| !l.trim().starts_with("NAME"))
            .skip(1)
            .take_while(|l| !l.trim().is_empty())
            .map(|l| {
                let l = l.trim_start_matches('\t');
                let depth = l.len() - l.trim_start().len();
                (depth, l.split_whitespace().map(str::to_owned).collect())
            })
            .collect()
    };
    let (paths, guids) = (rows(by_path), rows(by_guid));
    if paths.len() != guids.len() {
        return Vec::new();
    }
    let mut group = "";
    let top = paths.first().map_or(0, |(depth, _)| depth + 2);
    let mut unused: Option<usize> = None;
    let mut swapped: Option<usize> = None;
    let mut out = Vec::new();
    for ((depth, row), (_, ids)) in paths.iter().zip(&guids) {
        let (name, state) = (&row[0], row.get(1).map(String::as_str));
        if *depth == top {
            group = &ids[0];
        }
        if unused.is_none_or(|d| *depth <= d) {
            unused = ["cache", "spares"]
                .contains(&name.as_str())
                .then_some(*depth);
        }
        if swapped.is_none_or(|d| *depth <= d) {
            swapped =
                (name.starts_with("replacing-") || name.starts_with("spare-")).then_some(*depth);
        }
        let path = if name.starts_with('/') {
            Some(name)
        } else {
            row.iter()
                .position(|w| w == "was")
                .and_then(|i| row.get(i + 1))
        };
        if let (None, Some(state), Some(path)) = (unused, state, path) {
            out.push(Device {
                guid: ids[0].clone(),
                group: group.to_owned(),
                path: path.clone(),
                used: ["ONLINE", "DEGRADED"].contains(&state),
                missing: ["UNAVAIL", "REMOVED"].contains(&state) && swapped.is_none(),
                dropped: state != "UNAVAIL",
            });
        }
    }
    out
}

/// What `zdb` reads from a device, unless its disk doesn't answer.
fn zdb(what: &str, path: &str) -> Option<String> {
    let disk = super::layout::kernel_disk(path);
    super::silent::output(disk.as_deref(), "zdb", &[what, path])
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The id of the connected disk that carries exactly this device.
fn connected(pool: &ManagedPool, pool_guid: &str, device: &Device) -> Option<String> {
    let known = || {
        let kernel = super::layout::kernel_disk(&device.path)?;
        let disks = super::inventory::passive();
        let disk = disks.iter().find(|d| d.name == kernel)?;
        pool.disks.contains(&disk.id).then(|| disk.id.clone())
    };
    let disk = std::path::Path::new(&device.path)
        .exists()
        .then(known)
        .flatten()?;
    let label = zdb("-l", &device.path)?;
    (label_ids(&label) == Some((pool_guid, &device.guid))).then_some(disk)
}

/// The pool and the device a label is for, from `zdb -l`.
pub(super) fn label_ids(label: &str) -> Option<(&str, &str)> {
    let value = |key: &str| label.lines().find_map(|l| l.trim().strip_prefix(key));
    Some((value("pool_guid: ")?, value("guid: ")?))
}

/// The devices that were absent when the pool was last opened with this one,
/// from its label. ZFS drops the mark once both are in use together.
pub(super) fn opened_without(label: &str) -> BTreeSet<String> {
    let mut guid = "";
    let mut absent = BTreeSet::new();
    for line in label.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix("guid: ") {
            guid = id;
        } else if line == "not_present: 1" {
            absent.insert(guid.to_owned());
        }
    }
    absent
}

fn keep(result: Result<(), crate::operation::Refusal>) {
    if let Err(e) = result {
        tracing::error!(e = %e.1, "the disks missing from a pool can't be saved");
    }
}

/// Since when a device and the disk the pool runs on differ, if that disk was
/// away itself.
fn apart(away: &BTreeMap<String, Away>, device: &Device, devices: &[Device]) -> Option<u64> {
    let used = devices.iter().filter(|d| d.used && d.group == device.group);
    used.filter_map(|d| away.get(&d.guid).filter(|a| a.returned.is_none()))
        .map(|a| a.since)
        .min()
}

/// Saves when the pool was first open without a device. If the device was
/// written to after that, it was used alone, and ZFS would drop what only it
/// has.
fn note(state: &StateFiles, pool: &ManagedPool, device: &Device, devices: &[Device]) {
    let mut away = state.durable().away;
    let before = away.remove(&device.guid);
    if before.as_ref().is_some_and(|a| a.returned.is_none()) {
        return;
    }
    let since = if device.dropped {
        transaction(pool)
    } else {
        try_run("zpool", &["history", "-i", &pool.name]).and_then(|h| last_open(&h))
    };
    let Some(since) =
        since.map(|since: u64| apart(&away, device, devices).map_or(since, |a| a.min(since)))
    else {
        return;
    };
    // One that was still being brought up to date is complete only until it
    // was first away.
    let (lacks, time) = before.map_or_else(|| (since, Some(super::now())), |a| (a.lacks, a.time));
    keep(state.update_durable(|s| {
        s.away.insert(
            device.guid.clone(),
            Away {
                pool: pool.name.clone(),
                since,
                lacks,
                time,
                returned: None,
                changed: None,
            },
        );
        Ok(())
    }));
}

/// The connected disk of a pool that has changes the pool doesn't have.
pub fn changed_disk<'a>(durable: &'a Durable, pool: &ManagedPool) -> Option<&'a String> {
    durable
        .away
        .values()
        .filter(|a| a.pool == pool.name)
        .filter_map(|a| a.changed.as_ref())
        .find(|id| pool.disks.contains(id))
}

/// The newest transaction on a device, from `zdb -lu`.
fn last_write(blocks: &str) -> Option<u64> {
    blocks
        .lines()
        .filter_map(|l| l.trim().strip_prefix("txg = ")?.parse().ok())
        .max()
}

/// The transaction at which the pool was last opened, from `zpool history -i`.
fn last_open(history: &str) -> Option<u64> {
    let line = history
        .lines()
        .rfind(|l| l.contains("] open pool version"))?;
    line.split_once("[txg:")?.1.split_once(']')?.0.parse().ok()
}

// With `autoexpand`, `zpool online` requires the whole disk path, not a partition or ZFS ID.
fn whole_disk(path: &str) -> &str {
    path.rsplit_once("-part")
        .filter(|(_, n)| n.parse::<u32>().is_ok())
        .map_or(path, |(disk, _)| disk)
}

fn bring_back(
    state: &StateFiles,
    pool: &ManagedPool,
    pool_guid: &str,
    device: &Device,
    all: &[Device],
    disk: String,
) {
    let Some(away) = state.durable().away.remove(&device.guid) else {
        return;
    };
    if away.changed.is_some() {
        return;
    }
    let key = format!("{}/{}", pool.name, device.guid);
    let tries = TRIED.lock().map_or(TRIES, |mut tried| {
        let tries = tried.entry(key).or_default();
        *tries = tries.saturating_add(1);
        *tries
    });
    if tries > TRIES {
        return;
    }
    let blocks = zdb("-lu", &device.path).unwrap_or_default();
    let Some(last) = last_write(&blocks) else {
        tracing::warn!(pool = pool.name, disk, "a returned disk can't be read");
        return;
    };
    // The open transaction advances while nothing is saved, so changes made
    // elsewhere can have lower numbers than the record.
    let absent = opened_without(&blocks);
    let used_alone = all.iter().any(|d| d.used && absent.contains(&d.guid));
    if last >= away.since || used_alone {
        tracing::warn!(
            pool = pool.name,
            disk,
            "a returned disk has changes of its own"
        );
        keep(state.update_durable(|s| {
            if let Some(away) = s.away.get_mut(&device.guid) {
                away.changed = Some(disk);
            }
            Ok(())
        }));
        return;
    }
    let scan = || {
        try_run("zpool", &["status", &pool.name]).and_then(|s| {
            Some(
                s.lines()
                    .find(|l| l.trim().starts_with("scan:"))?
                    .to_owned(),
            )
        })
    };
    let before = scan();
    let starting = |on: bool| {
        if let Ok(mut pools) = STARTING.lock() {
            if on {
                pools.insert(pool.name.clone());
            } else {
                pools.remove(&pool.name);
            }
        }
    };
    if connected(pool, pool_guid, device) != Some(disk) {
        return;
    }
    let Some(now) = transaction(pool) else {
        return;
    };
    // Saved first: once it is used, its label no longer shows that it lacks
    // something.
    let noted = state.update_durable(|s| {
        if let Some(away) = s.away.get_mut(&device.guid) {
            away.returned = Some(now);
        }
        Ok(())
    });
    if let Err(e) = noted {
        keep(Err(e));
        return;
    }
    starting(true);
    let result = run(
        "command-failed",
        "zpool",
        &["online", &pool.name, whole_disk(&device.path)],
    );
    // The copying starts a moment later.
    let mut back = false;
    for _ in 0..20 {
        if result.is_err() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        back = devices(pool)
            .is_some_and(|(all, _)| all.iter().any(|d| d.guid == device.guid && d.used));
        if back && scan() != before {
            break;
        }
    }
    let unused = |all: &[Device]| all.iter().any(|d| d.guid == device.guid && !d.used);
    if !back && devices(pool).is_some_and(|(all, _)| unused(&all)) {
        // ZFS may have written to it for a moment.
        let now = transaction(pool).unwrap_or(now);
        keep(state.update_durable(|s| {
            if let Some(away) = s.away.get_mut(&device.guid) {
                away.returned = None;
                away.since = away.since.max(now);
            }
            Ok(())
        }));
    }
    starting(false);
    match result {
        Ok(_) if back => {
            tracing::info!(
                pool = pool.name,
                device.path,
                "a returned disk is used again"
            );
            // At once, as it can go away again before the next look.
            if let Some((devices, idle)) = devices(pool) {
                forget_complete(state, pool, &devices, idle);
            }
        }
        Ok(_) => tracing::warn!(
            pool = pool.name,
            device.path,
            tries,
            "ZFS doesn't use a returned disk"
        ),
        Err(e) => {
            tracing::warn!(pool = pool.name, device.path, tries, e = %e.1, "a returned disk can't be used")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_device_is_brought_back() {
        let status = |rows: &[&str]| {
            format!(
                "  pool: tank\n state: DEGRADED\nconfig:\n\n\tNAME STATE READ WRITE CKSUM\n\t{}\n\nerrors: No known data errors\n",
                rows.join("\n\t")
            )
        };
        let paths = status(&[
            "tank DEGRADED 0 0 0",
            "  raidz1-0 DEGRADED 0 0 0",
            "    11 UNAVAIL 0 0 0 was /dev/disk/by-id/a-part1",
            "    /dev/disk/by-id/b-part1 REMOVED 0 0 0",
            "    /dev/disk/by-id/c-part1 FAULTED 0 0 9 too many errors",
            "    /dev/disk/by-id/d-part1 OFFLINE 0 0 0",
            "    replacing-4 DEGRADED 0 0 0",
            "      15 UNAVAIL 0 0 0 was /dev/disk/by-id/e-part1",
            "      /dev/disk/by-id/f-part1 ONLINE 0 0 0",
            "cache",
            "  17 UNAVAIL 0 0 0 was /dev/disk/by-id/g-part1",
        ]);
        let guids = status(&[
            "1 DEGRADED 0 0 0",
            "  2 DEGRADED 0 0 0",
            "    11 UNAVAIL 0 0 0 was /dev/disk/by-id/a-part1",
            "    12 REMOVED 0 0 0",
            "    13 FAULTED 0 0 9 too many errors",
            "    14 OFFLINE 0 0 0",
            "    4 DEGRADED 0 0 0",
            "      15 UNAVAIL 0 0 0 was /dev/disk/by-id/e-part1",
            "      16 ONLINE 0 0 0",
            "cache",
            "  17 UNAVAIL 0 0 0 was /dev/disk/by-id/g-part1",
        ]);
        let found = devices_in(&paths, &guids);
        let of = |which: fn(&Device) -> bool| -> Vec<&str> {
            let of = found.iter().filter(|d| which(d));
            of.map(|d| d.guid.as_str()).collect()
        };
        assert_eq!(of(|d| d.missing), ["11", "12"]);
        assert_eq!(of(|d| !d.used), ["11", "12", "13", "14", "15"]);
        assert_eq!(of(|d| !d.dropped), ["11", "15"]);
        assert_eq!(found[0].path, "/dev/disk/by-id/a-part1");
        assert!(found.iter().all(|d| d.group == "2" && !d.is_joined(&found)));
        // The pool was started with 16 only, which was away itself.
        let was_away = Away {
            pool: "tank".into(),
            since: 9,
            lacks: 9,
            changed: None,
            time: None,
            returned: None,
        };
        let away = BTreeMap::from([("16".to_owned(), was_away)]);
        assert_eq!(apart(&away, &found[0], &found), Some(9));
        assert!(idle("scan: resilvered 9M in 00:01 with 3 errors on x"));
        assert!(!idle("scan: scrub in progress since x"));
        assert_eq!(whole_disk("/dev/disk/by-id/a-part1"), "/dev/disk/by-id/a");
        let label = "    name: 'tank'\n    pool_guid: 1\n    top_guid: 2\n    guid: 11\n    vdev_tree:\n        guid: 2\n";
        assert_eq!(label_ids(label), Some(("1", "11")));
        assert_eq!(
            last_write("Uberblock[1]\n\ttxg = 21\nUberblock[2]\n\ttxg = 9\n"),
            Some(21)
        );
        let history = "2026-01-01.10:00:00 [txg:4] open pool version 5000; uts x\n2026-01-02.10:00:00 [txg:23] open pool version 5000; uts x\n2026-01-02.10:00:01 [txg:25] import pool version 5000\n";
        assert_eq!(last_open(history), Some(23));
    }
    #[test]
    fn a_copy_counts_only_when_it_ran_without_a_break() {
        let shown = |events: &[&str]| {
            let line = |e: &&str| format!("2026-01-01.10:00:00 [txg:{e}\n");
            copied(&events.iter().map(line).collect::<String>(), 10, 20)
        };
        let (open, off) = ("4] open pool version 5000", "22] scan done errors=0");
        let copying = "21] scan setup func=2 mintxg=9 maxtxg=20";
        let checked = "31] scan setup func=1 mintxg=0 maxtxg=30";
        assert_eq!(shown(&[open, copying, off]), Copied::Complete);
        assert_eq!(shown(&[open, copying]), Copied::Open);
        // Nothing was copied yet, or the start of the history is lost.
        assert_eq!(shown(&[open]), Copied::Broken);
        assert_eq!(shown(&[copying, off]), Copied::Broken);
        // The disk it was copied from went, and came back later.
        let broken = [open, copying, "22] scan done errors=7"];
        let again = [
            &broken[..],
            &[
                "25] scan setup func=2 mintxg=22 maxtxg=24",
                "26] scan done errors=0",
            ],
        ]
        .concat();
        assert_eq!(shown(&again), Copied::Broken);
        // Opened again while copying.
        let restarted = [open, copying, "22] open pool version 5000", off];
        assert_eq!(shown(&restarted), Copied::Broken);
        // Only a full check since then counts, once it ends without errors.
        let check = |end| shown(&[&again[..], &[checked, end]].concat());
        assert_eq!(check("32] scan done errors=0"), Copied::Complete);
        assert_eq!(check("32] scan done errors=2"), Copied::Failed);
        assert_eq!(check("32] scan cancelled errors=0"), Copied::Broken);
        // One that covered only what ZFS knew to be missing.
        let part = [
            "31] scan setup func=1 mintxg=22 maxtxg=30",
            "32] scan done errors=0",
        ];
        assert_eq!(shown(&[&again[..], &part[..]].concat()), Copied::Broken);
        let early = [
            "15] scan setup func=1 mintxg=0 maxtxg=14",
            "16] scan done errors=0",
        ];
        assert_eq!(shown(&[&[open][..], &early[..]].concat()), Copied::Broken);
    }
}
