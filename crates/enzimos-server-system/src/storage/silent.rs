//! Disks that don't answer, and commands that must not wait for them.
//!
//! A program that reads from such a disk can't be ended until the disk
//! answers. So [`watch`] finds these disks in the kernel's own counters,
//! which wakes no resting disk, and commands leave them out.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// How long a command may wait for a disk. One that was resting needs up to
/// 20 seconds.
const LIMIT: Duration = Duration::from_secs(40);
const SILENT_AFTER: Duration = Duration::from_secs(35);
/// A disk that needs longer than this for each request, all the time, is as
/// good as silent: the kernel gives up on each request after a while.
const PER_REQUEST: u64 = 2;
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A silent disk that has answered a read this fast is back.
const PROMPT: Duration = Duration::from_secs(10);
const PROBE_EVERY: Duration = Duration::from_secs(30);

static SILENT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Commands that ran out of time and still wait for their disk.
static STUCK: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static PROBED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Held by the one command that may be waiting for a disk.
static TURN: Mutex<()> = Mutex::new(());

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The kernel names of the disks that don't answer.
pub fn disks() -> BTreeSet<String> {
    lock(&SILENT).clone()
}

pub fn is(disk: &str) -> bool {
    lock(&SILENT).contains(disk)
}

fn found(disk: &str) {
    if lock(&SILENT).insert(disk.to_owned()) {
        tracing::warn!(disk, "the disk doesn't answer");
    }
}

fn back(disk: &str) {
    if lock(&SILENT).remove(disk) {
        tracing::info!(disk, "the disk answers again");
    }
}

/// Since when a disk has had requests waiting without a break, and how many
/// it had finished then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Busy {
    since: Instant,
    done: u64,
}

fn still_busy(before: Option<Busy>, done: u64, waiting: u64, now: Instant) -> Option<Busy> {
    if waiting == 0 {
        return None;
    }
    let slow = |b: &Busy| {
        done.saturating_sub(b.done) * PER_REQUEST <= now.duration_since(b.since).as_secs()
    };
    Some(before.filter(slow).unwrap_or(Busy { since: now, done }))
}

/// Finished and waiting requests from `/sys/block/DISK/stat`.
fn counters(stat: &str) -> Option<(u64, u64)> {
    let n: Vec<u64> = stat
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let at = |i: usize| n.get(i).copied().unwrap_or(0);
    // Reads, writes, discards and flushes.
    Some((at(0) + at(4) + at(11) + at(15), *n.get(8)?))
}

/// Keeps [`disks`] up to date for as long as the service runs.
pub fn watch() {
    let mut busy: BTreeMap<String, Busy> = BTreeMap::new();
    let mut probed: BTreeMap<String, Instant> = BTreeMap::new();
    loop {
        let now = Instant::now();
        let mut present = BTreeSet::new();
        for entry in std::fs::read_dir("/sys/block")
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if crate::query::is_virtual_block_device(&name)
                || ["dm-", "md", "nbd"].iter().any(|p| name.starts_with(p))
            {
                continue;
            }
            let Some((done, waiting)) = std::fs::read_to_string(entry.path().join("stat"))
                .ok()
                .and_then(|s| counters(&s))
            else {
                continue;
            };
            present.insert(name.clone());
            match still_busy(busy.get(&name).copied(), done, waiting, now) {
                Some(b) => {
                    if now.duration_since(b.since) >= SILENT_AFTER {
                        found(&name);
                    } else if b.since == now && busy.contains_key(&name) {
                        back(&name);
                    }
                    busy.insert(name, b);
                }
                None => {
                    busy.remove(&name);
                    if is(&name)
                        && !lock(&PROBED).contains(&name)
                        && probed
                            .get(&name)
                            .is_none_or(|t| now.duration_since(*t) >= PROBE_EVERY)
                    {
                        probed.insert(name.clone(), now);
                        let _ = std::thread::Builder::new()
                            .name("silent-disk".into())
                            .spawn(move || probe(&name));
                    }
                }
            }
        }
        busy.retain(|d, _| present.contains(d));
        lock(&SILENT).retain(|d| present.contains(d));
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Reads once from a silent disk that nothing else waits for. Also a quick
/// error is an answer.
fn probe(disk: &str) {
    #[repr(align(4096))]
    struct Sector([u8; 4096]);
    lock(&PROBED).insert(disk.to_owned());
    let start = Instant::now();
    if let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT | libc::O_CLOEXEC)
        .open(format!("/dev/{disk}"))
    {
        let _ = file.read_at(&mut Sector([0; 4096]).0, 0);
    }
    lock(&PROBED).remove(disk);
    if start.elapsed() < PROMPT {
        back(disk);
    }
}

/// The output of a command, or `None` when a disk kept it waiting too long
/// or it can't be started. `disk` is the only one it reads, if it is only one.
/// One runs at a time, so a silent disk never holds up more than one.
pub fn output(disk: Option<&str>, program: &str, args: &[&str]) -> Option<Output> {
    let key = format!("{program} {}", args.join(" "));
    let _turn = lock(&TURN);
    if disk.is_some_and(is) || lock(&STUCK).contains(&key) {
        return None;
    }
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let known = disks();
    let start = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(stdout) => {
                return Some(Output {
                    status: child.wait().ok()?,
                    stdout,
                    stderr: Vec::new(),
                });
            }
            Err(_) if start.elapsed() >= LIMIT => break,
            // Another disk is silent now: it is the one that is waited for.
            Err(_) if disk.is_none() && !disks().is_subset(&known) => break,
            Err(_) if disk.is_some_and(is) => break,
            Err(_) => {}
        }
    }
    tracing::warn!(key, "a disk doesn't answer this command");
    if let Some(disk) = disk
        && start.elapsed() >= LIMIT
    {
        found(disk);
    }
    let _ = child.kill();
    lock(&STUCK).insert(key.clone());
    std::thread::spawn(move || {
        let _ = child.wait();
        lock(&STUCK).remove(&key);
    });
    None
}

/// A command that needs no disk in particular, such as `lsblk`.
pub fn run(program: &str, args: &[&str]) -> Option<String> {
    scan(program, |_| args.iter().map(|&a| a.to_owned()).collect())
}

/// The output of a command that looks at all disks but the silent ones.
/// `args` gets those; the command is tried again when one more turns up.
fn scan(program: &str, args: impl Fn(&BTreeSet<String>) -> Vec<String>) -> Option<String> {
    loop {
        let silent = disks();
        let args = args(&silent);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match output(None, program, &args) {
            Some(out) if out.status.success() => {
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            None if !disks().is_subset(&silent) => {}
            _ => return None,
        }
    }
}

/// A disk, its partitions and everything that is built on them.
pub fn parts(disk: &str) -> BTreeSet<String> {
    fn add(dir: &Path, name: &str, out: &mut BTreeSet<String>) {
        if !out.insert(name.to_owned()) {
            return;
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let child = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join("partition").exists() {
                add(&entry.path(), &child, out);
            }
        }
        for entry in std::fs::read_dir(dir.join("holders"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let child = entry.file_name().to_string_lossy().into_owned();
            add(&Path::new("/sys/block").join(&child), &child, out);
        }
    }
    let mut out = BTreeSet::new();
    add(&Path::new("/sys/block").join(disk), disk, &mut out);
    out
}

/// `pvs`, `lvs` or `vgs`, without the silent disks.
pub fn lvm(program: &str, args: &[&str]) -> Option<String> {
    scan(program, |silent| {
        let mut all: Vec<String> = args.iter().map(|&a| a.to_owned()).collect();
        if !silent.is_empty() {
            let out: Vec<String> = silent
                .iter()
                .flat_map(|d| parts(d))
                .map(|p| format!("\"r|^/dev/{p}$|\""))
                .collect();
            all.push("--config".into());
            all.push(format!("devices {{ filter = [ {} ] }}", out.join(", ")));
        }
        all
    })
}

/// The pools ZFS finds on the disks, without the silent ones.
pub fn zpool_import_scan() -> Option<String> {
    scan("zpool", |silent| {
        let mut args = vec!["import".to_owned()];
        args.extend(import_from(silent));
        args
    })
}

/// Where `zpool import` looks for disks, without the silent ones.
pub fn import_from(silent: &BTreeSet<String>) -> Vec<String> {
    const BY_ID: &str = "/dev/disk/by-id";
    if silent.is_empty() {
        return vec!["-d".into(), BY_ID.into()];
    }
    let out: BTreeSet<String> = silent.iter().flat_map(|d| parts(d)).collect();
    let mut links: Vec<_> = std::fs::read_dir(BY_ID)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    links.sort();
    links
        .into_iter()
        .filter(|link| {
            std::fs::canonicalize(link)
                .ok()
                .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
                .is_some_and(|name| !out.contains(&name))
        })
        .flat_map(|link| ["-d".to_owned(), link.to_string_lossy().into_owned()])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_disk_that_finishes_almost_nothing_is_silent() {
        let start = Instant::now();
        // Seconds of waiting without a break, looking as `watch` does.
        let waits = |done: &dyn Fn(u64) -> u64, waiting: &dyn Fn(u64) -> u64| {
            let mut busy = None;
            (0..=60)
                .step_by(2)
                .map(|s| {
                    let now = start + Duration::from_secs(s);
                    busy = still_busy(busy, done(s), waiting(s), now);
                    busy.map_or(0, |b| now.duration_since(b.since).as_secs())
                })
                .max()
                .unwrap()
        };
        let limit = SILENT_AFTER.as_secs();
        // Never answers; an error after each time limit of the kernel.
        assert!(waits(&|_| 7, &|_| 1) >= limit);
        assert!(waits(&|s| s / 31, &|_| 1) >= limit);
        // Works; starts to turn for 20 seconds; now and then a request.
        assert!(waits(&|s| s * 50, &|_| 8) < limit);
        assert!(waits(&|s| s.saturating_sub(20) * 50, &|_| 2) < limit);
        assert!(waits(&|s| s / 10, &|s| u64::from(s % 10 == 0)) < limit);
        assert_eq!(
            counters("  10 0 80 5 4 0 32 2  3 9 9 1 0 0 0 2 0"),
            Some((17, 3))
        );
    }
}
