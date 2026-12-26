//! Disks that don't answer, and commands that must not wait for them.
//!
//! A program that reads from such a disk can't be ended until the disk
//! answers. So [`watch`] finds these disks in the kernel's own counters,
//! which wakes no resting disk, and commands leave them out.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::state::ManagedPool;

/// How long a command may wait for a disk. One that was resting needs up to
/// 20 seconds.
pub(super) const LIMIT: Duration = Duration::from_secs(40);
const SILENT_AFTER: Duration = Duration::from_secs(35);
/// A disk that needs longer than this for each request, all the time, is as
/// good as silent: the kernel gives up on each request after a while.
const PER_REQUEST: u64 = 2;
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A silent disk that has answered a read this fast is back.
const PROMPT: Duration = Duration::from_secs(10);
const PROBE_EVERY: Duration = Duration::from_secs(30);
/// How long the start-up waits for the disks. Some need most of this to turn.
const FIRST_READ: Duration = Duration::from_secs(60);
/// How long a pool stays closed for a silent disk before it is opened without
/// it, if it can be.
const GIVE_UP: Duration = Duration::from_secs(600);
/// The disks that were silent at boot, once they were looked at, and those
/// without their names.
const AT_BOOT: &str = "/run/enzimos-server-silent-disks";
const ASK_AFTER: Duration = Duration::from_secs(10);
/// How long after a timeout the kernel may finish requests with an error.
const GIVES_UP_WITHIN: Duration = Duration::from_secs(6);
const BY_ID: &str = "/dev/disk/by-id";
/// How the types of both partitions end that ZFS makes on a disk.
const ZFS_PARTITION: &str = "-1dd2-11b2-99a6-080020736631";

static SILENT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static UNANSWERED: Mutex<BTreeMap<String, Unanswered>> = Mutex::new(BTreeMap::new());
/// Disks that a read of our own waits for, see [`ask`].
static ASKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Commands that ran out of time and still wait for their disk.
static STUCK: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Since when a closed pool waits for a silent disk.
static HELD: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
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
        name_again(disk);
    }
}

/// Gives a disk back the names that `hide` took away.
fn name_again(disk: &str) {
    for name in parts(disk) {
        let device = format!("/dev/{name}");
        let _ = super::try_run("udevadm", &["trigger", "--action=change", &device]);
    }
}

/// The real disks, by their kernel names.
fn physical() -> BTreeSet<String> {
    std::fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            !crate::query::is_virtual_block_device(name)
                && !["dm-", "md", "nbd"].iter().any(|p| name.starts_with(p))
        })
        .collect()
}

/// Reads a little from all disks at once, and notes the silent ones: whatever
/// opens the pools would wait for them, and keep every other pool waiting too.
pub fn look_at_boot() {
    let start = Instant::now();
    // A program that waits for a disk can't be ended. Then it is left behind.
    let mut asked: BTreeMap<String, Child> = physical()
        .into_iter()
        .filter_map(|disk| {
            let input = format!("if=/dev/{disk}");
            let child = Command::new("dd")
                .args([&input, "of=/dev/null", "bs=4096", "count=1", "iflag=direct"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            Some((disk, child))
        })
        .collect();
    while !asked.is_empty() && start.elapsed() < FIRST_READ {
        asked.retain(|disk, child| {
            let Ok(Some(status)) = child.try_wait() else {
                return true;
            };
            // The kernel gave up on it.
            if !status.success() && start.elapsed() >= PROMPT {
                found(disk);
            }
            false
        });
        std::thread::sleep(Duration::from_millis(50));
    }
    for (disk, mut child) in asked {
        found(&disk);
        let _ = child.kill();
    }
    let silent: Vec<String> = disks().into_iter().collect();
    if let Err(e) = std::fs::write(AT_BOOT, silent.join("\n")) {
        tracing::warn!(%e, "the disks that don't answer can't be noted");
    }
}

/// Starts from what [`look_at_boot`] found, or looks if nothing has yet.
/// [`watch`] notices when one of these disks answers.
pub fn recall_or_look() {
    if !Path::new(AT_BOOT).exists() {
        look_at_boot();
    }
    recall();
}

/// Starts from what [`look_at_boot`] found.
pub fn recall() {
    let present = physical();
    let noted = std::fs::read_to_string(AT_BOOT).unwrap_or_default();
    for disk in noted.lines().filter(|d| present.contains(*d)) {
        found(disk);
    }
}

/// The ids of the disks that answer, if not all do.
pub fn answering() -> BTreeSet<String> {
    if disks().is_empty() {
        return BTreeSet::new();
    }
    let disks = super::inventory::answering();
    disks.into_iter().map(|d| d.id).collect()
}

/// Whether a closed pool waits for a disk that isn't in `answering`. A silent
/// disk may not even show which one it is, so any may be the one.
pub fn holds(pool: &ManagedPool, answering: &BTreeSet<String>) -> bool {
    waits(
        &mut lock(&HELD),
        pool,
        !disks().is_empty() && pool.disks.iter().any(|d| !answering.contains(d)),
        Instant::now(),
    )
}

fn waits(
    held: &mut BTreeMap<String, Instant>,
    pool: &ManagedPool,
    incomplete: bool,
    now: Instant,
) -> bool {
    if !incomplete {
        held.remove(&pool.name);
        return false;
    }
    let since = *held.entry(pool.name.clone()).or_insert(now);
    now.duration_since(since) < GIVE_UP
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

/// Since when a disk has had requests waiting and answered none.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Unanswered {
    since: Instant,
    done: u64,
    timeouts: u64,
    timed_out: Option<Instant>,
}

/// A request that the kernel gives up on is finished too, but only right after
/// a timeout. Everything else that is finished has been answered.
fn still_unanswered(
    before: Option<Unanswered>,
    (done, waiting, timeouts): (u64, u64, u64),
    now: Instant,
) -> Option<Unanswered> {
    if waiting == 0 {
        return None;
    }
    let new = Unanswered {
        since: now,
        done,
        timeouts,
        timed_out: None,
    };
    let Some(b) = before else { return Some(new) };
    let timed_out = (timeouts > b.timeouts).then_some(now).or(b.timed_out);
    let given_up = timed_out.is_some_and(|t| now.duration_since(t) <= GIVES_UP_WITHIN);
    if done != b.done && !given_up {
        return Some(new);
    }
    Some(Unanswered {
        since: b.since,
        timed_out,
        ..new
    })
}

/// How many requests have timed out on this disk.
fn timeouts(disk: &str) -> u64 {
    std::fs::read_to_string(format!("/sys/block/{disk}/device/iotmo_cnt"))
        .ok()
        .and_then(|n| u64::from_str_radix(n.trim().trim_start_matches("0x"), 16).ok())
        .unwrap_or(0)
}

/// The disks that have had requests waiting for this long and answered none.
pub(crate) fn unanswered(limit: Duration) -> BTreeMap<String, Duration> {
    lock(&UNANSWERED)
        .iter()
        .map(|(d, b)| (d.clone(), b.since.elapsed()))
        .filter(|(_, since)| *since >= limit)
        .collect()
}

/// Keeps one read waiting for a disk that others wait for. A disk that still
/// answers anything answers this one as well.
fn ask(disk: &str) {
    while lock(&UNANSWERED).contains_key(disk) {
        if read_once(disk) {
            lock(&UNANSWERED).remove(disk);
        } else {
            std::thread::sleep(LOOK_EVERY);
        }
    }
    lock(&ASKED).remove(disk);
}

/// Tells the kernel to let go of a disk that has answered nothing for `limit`.
/// All that waits for it fails at once. `false` if the disk has answered
/// meanwhile or the kernel is just resetting it.
pub(crate) fn disconnect(disk: &str, limit: Duration) -> bool {
    let dir = Path::new("/sys/block").join(disk);
    let nothing = |b: Unanswered| {
        let now = std::fs::read_to_string(dir.join("stat")).ok();
        b.since.elapsed() >= limit
            && now
                .and_then(|s| counters(&s))
                .is_some_and(|(done, waiting)| done == b.done && waiting > 0)
    };
    // Drivers of other kinds of disks give up on them by themselves.
    let asked = lock(&ASKED).contains(disk);
    let waits = lock(&UNANSWERED).get(disk).copied();
    if !disk.starts_with("sd") || !asked || !waits.is_some_and(nothing) {
        return false;
    }
    // The kernel only takes the word with a line break.
    let gone = std::fs::write(dir.join("device/state"), "offline\n");
    if let Err(e) = &gone {
        tracing::warn!(disk, %e, "the silent disk can't be disconnected yet");
    }
    gone.is_ok()
}

/// Takes a disconnected disk off the list of disks.
pub(crate) fn remove(disk: &str) -> std::io::Result<()> {
    let dir = Path::new("/sys/block").join(disk);
    // The kernel would first ask it to save its cache and to stop, and wait
    // minutes for an answer.
    let entries = std::fs::read_dir(dir.join("device/scsi_disk"));
    for entry in entries.into_iter().flatten().flatten() {
        let set = |name, value| std::fs::write(entry.path().join(name), value);
        if let Err(e) = set("cache_type", "temporary write through")
            .and_then(|()| set("manage_system_start_stop", "0"))
        {
            tracing::warn!(disk, %e, "the disconnected disk may take a while to disappear");
        }
    }
    match std::fs::write(dir.join("device/delete"), "1") {
        Err(e) if dir.exists() => Err(e),
        _ => Ok(()),
    }
}

/// Whether this disk or partition is gone, or the kernel has given up on it.
pub(crate) fn gone(dev: impl AsRef<Path>) -> bool {
    let Ok(dev) = std::fs::canonicalize(dev) else {
        return true;
    };
    dev.file_name()
        .is_some_and(|name| given_up(&Path::new("/sys/class/block").join(name)))
}

/// Such a disk stays listed but fails every request. One that is `blocked` is
/// only being reset. The state of a disk without one is not known.
pub(crate) fn given_up(block: &Path) -> bool {
    let Ok(block) = std::fs::canonicalize(block) else {
        return false;
    };
    ["device/state", "../device/state"].iter().any(|state| {
        std::fs::read_to_string(block.join(state)).is_ok_and(|s| {
            // The kernel still lists a disk while it takes it away.
            matches!(
                s.trim(),
                "offline"
                    | "transport-offline"
                    | "dead"
                    | "cancel"
                    | "deleted"
                    | "deleting"
                    | "deleting (no IO)"
            )
        })
    })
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

fn look_for_answer(disk: &str, counts: (u64, u64, u64), now: Instant) {
    let ask_it = {
        let mut all = lock(&UNANSWERED);
        let after = still_unanswered(all.get(disk).copied(), counts, now);
        match after {
            Some(b) => all.insert(disk.to_owned(), b),
            None => all.remove(disk),
        };
        after.is_some_and(|b| now.duration_since(b.since) >= ASK_AFTER)
    };
    if ask_it && lock(&ASKED).insert(disk.to_owned()) {
        let asked = disk.to_owned();
        let thread = std::thread::Builder::new().name("ask-disk".into());
        if thread.spawn(move || ask(&asked)).is_err() {
            lock(&ASKED).remove(disk);
        }
    }
}

/// Keeps [`disks`] up to date for as long as the service runs.
pub fn watch() {
    let mut busy: BTreeMap<String, Busy> = BTreeMap::new();
    let mut probed: BTreeMap<String, Instant> = BTreeMap::new();
    loop {
        let now = Instant::now();
        let mut present = BTreeSet::new();
        for name in physical() {
            let Some((done, waiting)) = std::fs::read_to_string(format!("/sys/block/{name}/stat"))
                .ok()
                .and_then(|s| counters(&s))
            else {
                continue;
            };
            present.insert(name.clone());
            look_for_answer(&name, (done, waiting, timeouts(&name)), now);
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
        lock(&UNANSWERED).retain(|d, _| present.contains(d));
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Whether the disk itself answers a read.
fn read_once(disk: &str) -> bool {
    #[repr(align(4096))]
    struct Sector([u8; 4096]);
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT | libc::O_CLOEXEC)
        .open(format!("/dev/{disk}"))
        .and_then(|file| file.read_at(&mut Sector([0; 4096]).0, 0))
        .is_ok()
}

/// Reads once from a silent disk that nothing else waits for. Also a quick
/// error is an answer.
fn probe(disk: &str) {
    lock(&PROBED).insert(disk.to_owned());
    let start = Instant::now();
    read_once(disk);
    lock(&PROBED).remove(disk);
    // The kernel answers for a disk it has given up on.
    if start.elapsed() < PROMPT && !given_up(&Path::new("/sys/block").join(disk)) {
        back(disk);
    }
}

/// The output of a command, or `None` when a disk kept it waiting too long
/// or it can't be started. `disk` is the only one it reads, if it is only one.
/// One runs at a time, so a silent disk never holds up more than one.
pub fn output(disk: Option<&str>, program: &str, args: &[&str]) -> Option<Output> {
    output_if(|| !disk.is_some_and(is), disk, program, args)
}

/// `ready` is asked when it is this command's turn: which disks are silent
/// can have changed since its arguments were chosen.
fn output_if(
    ready: impl FnOnce() -> bool,
    disk: Option<&str>,
    program: &str,
    args: &[&str],
) -> Option<Output> {
    let key = format!("{program} {}", args.join(" "));
    let _turn = lock(&TURN);
    if !ready() || lock(&STUCK).contains(&key) {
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

/// The devices `lsblk` lists, for everything that decides nothing about what
/// is on a disk. Even asking the kernel about a silent disk's queue can hang,
/// so `lsblk` doesn't get to see those. They come last, with `silent` set and
/// only what tells which disk it is.
pub fn lsblk(args: &[&str]) -> Option<Vec<Value>> {
    let left_out = std::cell::RefCell::new(BTreeSet::new());
    let listing = scan("lsblk", |silent| {
        left_out.replace(silent.clone());
        let mut all: Vec<String> = args.iter().map(|&a| a.to_owned()).collect();
        if !silent.is_empty() {
            all.extend(
                std::fs::read_dir("/sys/block")
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|d| !silent.contains(d) && !crate::query::is_virtual_block_device(d))
                    // Listed below their disks.
                    .filter(|d| !d.starts_with("dm-") && !d.starts_with("md"))
                    .map(|d| format!("/dev/{d}"))
                    // The paths behind an NVMe disk have no device.
                    .filter(|d| Path::new(d).exists()),
            );
        }
        all
    })?;
    let mut listing: Value = serde_json::from_str(&listing).ok()?;
    let mut devices = std::mem::take(listing["blockdevices"].as_array_mut()?);
    devices.extend(left_out.into_inner().iter().map(|d| entry(d)));
    Some(devices)
}

/// What udev knows about a disk or partition, without asking it.
pub(super) fn udev_record(name: &str) -> String {
    std::fs::read_to_string(format!("/sys/class/block/{name}/dev"))
        .and_then(|n| std::fs::read_to_string(format!("/run/udev/data/b{}", n.trim())))
        .unwrap_or_default()
}

fn udev_value(record: &str, key: &str) -> Option<String> {
    record
        .lines()
        .find_map(|l| l.strip_prefix("E:")?.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().to_owned())
}

/// Whether something on this disk is known, and nothing of it is ZFS.
fn without_zfs(records: &[String]) -> bool {
    let values = |key| records.iter().filter_map(move |r| udev_value(r, key));
    let mut kinds = values("ID_FS_TYPE")
        .chain(values("ID_PART_ENTRY_TYPE"))
        .peekable();
    kinds.peek().is_some() && kinds.all(|k| k != "zfs_member" && !k.ends_with(ZFS_PARTITION))
}

/// What `lsblk` would say about a silent disk, from udev's record of it and
/// what the kernel read as it was connected.
fn entry(disk: &str) -> Value {
    let dir = Path::new("/sys/block").join(disk);
    let text = |file: &str| {
        std::fs::read_to_string(dir.join(file))
            .map(|s| s.trim().to_owned())
            .ok()
            .filter(|s| !s.is_empty())
    };
    let page = |file: &str| std::fs::read(dir.join("device").join(file)).unwrap_or_default();
    let record = udev_record(disk);
    let udev = |keys: &[&str]| keys.iter().find_map(|key| udev_value(&record, key));
    let wwn = udev(&["ID_WWN_WITH_EXTENSION", "ID_WWN"])
        .or_else(|| Some(format!("0x{}", text("device/wwid")?.strip_prefix("naa.")?)))
        // An NVMe disk's.
        .or_else(|| text("wwid"));
    let serial = udev(&[
        "SCSI_IDENT_SERIAL",
        "ID_SCSI_SERIAL",
        "ID_SERIAL_SHORT",
        "ID_SERIAL",
    ])
    .or_else(|| text("device/serial"))
    .or_else(|| text("serial"))
    .unwrap_or_else(|| {
        // A header of four bytes comes first.
        String::from_utf8_lossy(page("vpd_pg80").get(4..).unwrap_or_default())
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_owned()
    });
    json!({
        "name": disk,
        "type": "disk",
        "size": text("size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 512,
        "model": text("device/model"),
        "serial": serial,
        "wwn": wwn,
        // A rotation rate of 1 stands for an SSD.
        "rota": page("vpd_pgb1").get(4..6).is_some_and(|rate| rate != [0, 1]),
        "tran": udev(&["ID_BUS"]),
        "silent": true,
    })
}

/// The output of a command that looks at all disks but the silent ones.
/// `args` gets those; the command is tried again when one more turns up.
fn scan(program: &str, args: impl Fn(&BTreeSet<String>) -> Vec<String>) -> Option<String> {
    loop {
        let silent = disks();
        let args = args(&silent);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match output_if(|| disks().is_subset(&silent), None, program, &args) {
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
        hide();
        let mut args = vec!["import".to_owned()];
        args.extend(import_from(silent));
        args
    })
}

/// Where `zpool import` looks for disks, without the silent ones.
pub fn import_from(silent: &BTreeSet<String>) -> Vec<String> {
    if silent.is_empty() {
        return vec!["-d".into(), BY_ID.into()];
    }
    names(silent)
        .1
        .into_iter()
        .flat_map(|link| ["-d".to_owned(), link.to_string_lossy().into_owned()])
        .collect()
}

/// Takes away the lasting names of the silent disks. ZFS also opens the disks
/// that it wasn't given, by the names it knows, even to list what it could
/// import. It would wait for them in the kernel, with every other pool behind.
/// Disks of other pools keep theirs, which is how those pools find them.
pub fn hide() {
    let mut silent = disks();
    silent.retain(|disk| {
        let records: Vec<String> = parts(disk).iter().map(|p| udev_record(p)).collect();
        !without_zfs(&records)
    });
    if silent.is_empty() {
        return;
    }
    // After a restart of the service they must get their names back as well.
    let noted = std::fs::read_to_string(AT_BOOT).unwrap_or_default();
    let mut all: BTreeSet<&str> = noted.lines().collect();
    all.extend(silent.iter().map(String::as_str));
    let all: Vec<&str> = all.into_iter().collect();
    if let Err(e) = std::fs::write(AT_BOOT, all.join("\n")) {
        tracing::warn!(%e, "the disks that don't answer can't be noted");
    }
    for link in names(&silent).0 {
        let _ = std::fs::remove_file(link);
    }
    // One of them may have answered meanwhile.
    for disk in silent.iter().filter(|d| !is(d)) {
        name_again(disk);
    }
}

/// The lasting names of the silent disks, and of all others.
fn names(silent: &BTreeSet<String>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let out: BTreeSet<String> = silent.iter().flat_map(|d| parts(d)).collect();
    let mut links: Vec<_> = std::fs::read_dir(BY_ID)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    links.sort();
    links.retain(|link| link.exists());
    links.into_iter().partition(|link| {
        std::fs::canonicalize(link)
            .ok()
            .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
            .is_some_and(|name| out.contains(&name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_waits_a_while_for_a_silent_disk() {
        let mut held = BTreeMap::new();
        let pool = ManagedPool {
            name: "tank".into(),
            kind: enzimos_server_protocol::PoolKind::Zfs,
            layout: enzimos_server_protocol::PoolLayout::Mirror,
            disks: Vec::new(),
            uuid: String::new(),
            datasets: Vec::new(),
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: "1".into(),
            luks_members: Vec::new(),
        };
        let start = Instant::now();
        let mut at =
            |s, incomplete| waits(&mut held, &pool, incomplete, start + Duration::from_secs(s));
        assert!(at(0, true));
        assert!(at(599, true));
        assert!(!at(600, true));
        // It answered, and is silent again.
        assert!(!at(700, false));
        assert!(at(710, true));
        // Only the disks of ZFS lose their names.
        let records = |kinds: &[&str]| kinds.iter().map(|k| format!("E:{k}\n")).collect::<Vec<_>>();
        assert!(!without_zfs(&records(&["ID_PART_TABLE_TYPE=gpt"])));
        assert!(!without_zfs(&records(&[
            "ID_PART_TABLE_TYPE=gpt",
            "ID_PART_ENTRY_TYPE=6a945a3b-1dd2-11b2-99a6-080020736631",
        ])));
        assert!(without_zfs(&records(&["ID_FS_TYPE=btrfs"])));
    }

    #[test]
    fn a_disk_the_kernel_gave_up_on_is_gone() {
        let sys = tempfile::tempdir().unwrap();
        let disk = sys.path().join("sda");
        let part = disk.join("sda1");
        std::fs::create_dir_all(&part).unwrap();
        assert!(!given_up(&disk) && !given_up(&part));
        std::fs::create_dir(disk.join("device")).unwrap();
        for (state, gone) in [
            ("running", false),
            ("blocked", false),
            ("offline", true),
            ("transport-offline", true),
            ("live", false),
            ("resetting", false),
            ("dead", true),
            ("cancel", true),
            ("deleted", true),
            ("deleting (no IO)", true),
        ] {
            std::fs::write(disk.join("device/state"), format!("{state}\n")).unwrap();
            assert_eq!((given_up(&disk), given_up(&part)), (gone, gone), "{state}");
        }
    }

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
        // What the kernel gives up on is no answer, everything else is.
        let at = |s| start + Duration::from_secs(s);
        let first = still_unanswered(None, (7, 1, 0), at(0));
        let gave_up = still_unanswered(first, (8, 9, 1), at(31));
        assert_eq!(gave_up.unwrap().since, at(0));
        let answered = still_unanswered(gave_up, (9, 9, 1), at(60));
        assert_eq!(answered.unwrap().since, at(60));
        assert_eq!(still_unanswered(gave_up, (8, 0, 1), at(60)), None);
        assert_eq!(
            counters("  10 0 80 5 4 0 32 2  3 9 9 1 0 0 0 2 0"),
            Some((17, 3))
        );
    }
}
