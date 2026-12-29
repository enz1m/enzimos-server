//! Volatile ATA recovery limits for redundant hard disks.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use enzimos_server_protocol::{Disk, PoolKind, PoolLayout};

use super::smart_pools::{self, IntentMount};
use super::state::{Durable, ManagedPool, StateFiles};
use super::{inventory, mirror, silent};

static DIRTY: AtomicBool = AtomicBool::new(true);
static WATCHER: OnceLock<thread::Thread> = OnceLock::new();

pub(super) fn changed() {
    DIRTY.store(true, Ordering::Release);
    if let Some(thread) = WATCHER.get() {
        thread.unpark();
    }
}

fn whole(pool: &ManagedPool, state: &Durable, disks: &[Disk]) -> bool {
    pool.disks.len() > 1
        && matches!(
            pool.layout,
            PoolLayout::Mirror | PoolLayout::Raidz1 | PoolLayout::Raidz2
        )
        && !super::health::replacing(&pool.name)
        && !state.stopped.contains_key(&pool.name)
        && !state.replacements.values().any(|r| r.pool == pool.name)
        && !state
            .away
            .values()
            .any(|a| a.pool == pool.name && a.changed.is_none())
        && match pool.kind {
            PoolKind::Zfs => {
                super::pool_mounted(&pool.name)
                    && std::fs::read_to_string(format!("/proc/spl/kstat/zfs/{}/state", pool.name))
                        .is_ok_and(|s| s.trim() == "ONLINE")
            }
            PoolKind::Btrfs => {
                !state.one_copy.contains(&pool.name)
                    && state.unproven_disks(pool).next().is_none()
                    && mirror::live_from(&pool.uuid, disks)
                        .is_ok_and(|live| pool.disks.iter().all(|id| live.contains(id)))
            }
            PoolKind::Array => false,
        }
}

fn suspended() -> i64 {
    use rustix::time::{ClockId, clock_gettime};
    let ms = |id| {
        let ts = clock_gettime(id);
        ts.tv_sec * 1000 + ts.tv_nsec / 1_000_000
    };
    ms(ClockId::Boottime) - ms(ClockId::Monotonic)
}

fn sequence(name: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/block/{name}/diskseq")).ok()
}

fn set(name: &str, seq: &str, short: bool) -> bool {
    let limit = if short { "70" } else { "200" };
    let run = |arg: &str| {
        if sequence(name).as_deref() != Some(seq) {
            return None;
        }
        let output = Command::new("timeout")
            .args(["-s", "KILL", "5", "smartctl"])
            .args(["-n", "standby,99", "-l", arg, &format!("/dev/{name}")])
            .env("LC_ALL", "C")
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    if run(&format!("scterc,{limit},{limit}")).is_none() {
        return false;
    }
    run("scterc").is_some_and(|reply| {
        ["Read:", "Write:"].iter().all(|key| {
            reply.lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next() == Some(*key) && words.next() == Some(limit)
            })
        })
    })
}

// Only this worker waits for the drive. A change interrupts backoff and
// commands on one attachment cannot overtake one another.
fn drive(name: String, seq: String, requests: mpsc::Receiver<(bool, i64)>) {
    let mut awake = None;
    let Ok(mut target) = requests.recv() else {
        return;
    };
    let mut delay = 1;
    loop {
        let (short, wake) = target;
        // First sight or wake-up always starts with a verified twenty seconds.
        let shorten = short && awake == Some(wake);
        let done = set(&name, &seq, shorten);
        if done {
            awake = Some(wake);
        }
        let wait = match (done, short == shorten) {
            (true, true) => Duration::MAX,
            (true, false) => Duration::ZERO,
            _ => Duration::from_secs(delay),
        };
        match requests.recv_timeout(wait) {
            Ok(new) => {
                target = requests.try_iter().last().unwrap_or(new);
                delay = 1;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                delay = if done { 1 } else { (delay * 2).min(300) }
            }
        }
    }
}

fn limits(
    mount: Option<&IntentMount>,
    state: &StateFiles,
    present: &BTreeMap<String, (String, bool)>,
) -> BTreeSet<String> {
    // The full inventory holds the shared disk command lock.
    let disks: Vec<_> = present
        .keys()
        .filter_map(|name| inventory::passive_one(name))
        .collect();
    let answering: BTreeSet<_> = disks
        .iter()
        .filter(|d| {
            !d.id.starts_with("name-") && disks.iter().filter(|other| other.id == d.id).count() == 1
        })
        .map(|d| d.id.clone())
        .collect();
    let (mut covered, mut only) = mount
        .and_then(|m| smart_pools::copies(m, &answering).ok())
        .unwrap_or_default();
    if let Ok(durable) = state.durable_checked() {
        for pool in &durable.pools {
            let ids = if pool.disks.iter().all(|id| answering.contains(id))
                && whole(pool, &durable, &disks)
            {
                &mut covered
            } else {
                &mut only
            };
            ids.extend(pool.disks.iter().cloned());
        }
    } else {
        covered.clear();
    }
    disks
        .into_iter()
        .filter(|d| covered.contains(&d.id) && !only.contains(&d.id))
        .map(|d| d.name)
        .collect()
}

fn hard_disk(name: &str) -> bool {
    let record = silent::udev_record(name);
    record.lines().any(|l| l == "E:ID_ATA=1")
        && !record.lines().any(|l| l == "E:ID_BUS=usb")
        && std::fs::read_to_string(format!("/sys/block/{name}/queue/rotational"))
            .is_ok_and(|v| v.trim() == "1")
}

// An array can lose a member without a physical unplug or a journal edit.
fn kernel_health() -> BTreeMap<std::path::PathBuf, String> {
    let mut health = BTreeMap::new();
    for (root, fields) in [
        ("/sys/block", &["md/degraded", "md/sync_action"][..]),
        ("/proc/spl/kstat/zfs", &["state"][..]),
    ] {
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            if root == "/sys/block" && !entry.file_name().as_encoded_bytes().starts_with(b"md") {
                continue;
            }
            for field in fields {
                let path = entry.path().join(field);
                if let Ok(value) = std::fs::read_to_string(&path) {
                    health.insert(path, value);
                }
            }
        }
    }
    health
}

pub fn watch(mount: Option<&IntentMount>, state: &StateFiles) {
    let _ = WATCHER.set(thread::current());
    let mut slept = suspended();
    let mut previous = (BTreeMap::new(), BTreeMap::new());
    let mut checked = Instant::now();
    let mut workers = BTreeMap::new();
    loop {
        let now = suspended();
        let silent = silent::disks();
        let present: BTreeMap<_, _> = silent::physical()
            .into_iter()
            .filter(|name| !silent.contains(name) && !silent::gone(format!("/dev/{name}")))
            .filter_map(|name| Some((name.clone(), (sequence(&name)?, hard_disk(&name)))))
            .collect();
        let health = kernel_health();
        let wake = (now - slept).abs() > 50;
        if wake {
            slept = now;
        }
        if DIRTY.swap(false, Ordering::Acquire)
            || wake
            || present != previous.0
            || health != previous.1
            || checked.elapsed() >= Duration::from_secs(60)
        {
            let covered = limits(mount, state, &present);
            workers.retain(|seq, _| present.values().any(|(s, _)| s == seq));
            for (name, (seq, ata)) in &present {
                let short = *ata && covered.contains(name);
                if !workers.contains_key(seq) && !*ata {
                    continue;
                }
                let (last, tx) = workers.entry(seq.clone()).or_insert_with(|| {
                    let (tx, rx) = mpsc::channel();
                    let (name, seq) = (name.clone(), seq.clone());
                    thread::spawn(move || drive(name, seq, rx));
                    (None, tx)
                });
                if *last != Some(short) || wake {
                    let _ = tx.send((short, slept));
                    *last = Some(short);
                }
            }
            previous = (present, health);
            checked = Instant::now();
        }
        thread::park_timeout(Duration::from_secs(2));
    }
}
