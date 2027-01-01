//! Scheduled pool health checks and replaceable-disk selection.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Mutex;

use enzimos_server_protocol::{
    DiskHealth, Pool, PoolCheck, PoolKind, PoolLayout, SecondCopy, StorageDisk,
};
use serde_json::{Value, json};

use super::array::{SNAPRAID_STATE, snapraid};
use super::state::{CheckRecord, Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, param_str, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

const DAY: i64 = 24 * 60 * 60;

/// Checks running now, and pools a replacement is working on: `pool/kind`
/// and `pool/replace`.
static BUSY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Marks `key` busy; false when it already is.
pub fn claim(key: &str) -> bool {
    let claimed = BUSY.lock().expect("busy lock").insert(key.to_owned());
    if claimed {
        super::error_time::changed();
    }
    claimed
}

pub fn release(key: &str) {
    BUSY.lock().expect("busy lock").remove(key);
    super::error_time::changed();
}

fn running(key: &str) -> bool {
    BUSY.lock().expect("busy lock").contains(key)
}

/// Whether anything is running on a pool.
pub fn pool_busy(pool: &str) -> bool {
    let prefix = format!("{pool}/");
    BUSY.lock()
        .expect("busy lock")
        .iter()
        .any(|k| k.starts_with(&prefix))
}

/// Marks a pool busy with `what`, unless anything is running on it already.
pub fn claim_idle(pool: &str, what: &str) -> Option<Claim> {
    let prefix = format!("{pool}/");
    let key = format!("{prefix}{what}");
    let mut busy = BUSY.lock().expect("busy lock");
    if busy.iter().any(|k| k.starts_with(&prefix)) {
        return None;
    }
    busy.insert(key.clone());
    drop(busy);
    super::error_time::changed();
    Some(Claim(key))
}

/// Ends with what it was made for.
pub struct Claim(String);

impl Drop for Claim {
    fn drop(&mut self) {
        release(&self.0);
    }
}

/// Whether a disk of the pool is being replaced or its copies completed.
pub fn replacing(pool: &str) -> bool {
    running(&format!("{pool}/replace"))
}

/// Seconds between runs, or `None` when the check is off.
pub fn interval(schedule: &str) -> Option<i64> {
    match schedule {
        "daily" => Some(DAY),
        "weekly" => Some(7 * DAY),
        "monthly" => Some(30 * DAY),
        _ => None,
    }
}

/// A pool's checks with their default schedules.
pub fn checks_for(pool: &ManagedPool) -> Vec<(&'static str, &'static str)> {
    match pool.kind {
        PoolKind::Zfs | PoolKind::Btrfs => vec![("scrub", "monthly")],
        PoolKind::Array
            if pool
                .array
                .as_ref()
                .is_some_and(|a| a.parity_mode == "snapraid") =>
        {
            vec![("sync", "daily"), ("scrub", "weekly")]
        }
        PoolKind::Array => Vec::new(),
    }
}

/// Whether a pool keeps copies or parity, so a lost disk can be rebuilt.
pub fn redundant(pool: &ManagedPool) -> bool {
    match pool.kind {
        PoolKind::Zfs => pool.layout != PoolLayout::Single,
        PoolKind::Btrfs => pool.layout == PoolLayout::Mirror,
        PoolKind::Array => pool
            .array
            .as_ref()
            .is_some_and(|a| a.parity_mode == "snapraid"),
    }
}

/// The member disks to offer for replacement: missing, reporting SMART
/// trouble, or not known to hold everything. Only for pools that can rebuild
/// them.
pub fn replaceable(pool: &ManagedPool, durable: &Durable, disks: &[StorageDisk]) -> Vec<String> {
    if !redundant(pool) {
        return Vec::new();
    }
    pool.disks
        .iter()
        .filter(|id| match disks.iter().find(|d| &d.disk.id == *id) {
            None => true,
            Some(d) => {
                matches!(d.disk.health, DiskHealth::Attention | DiskHealth::Failing)
                    || durable.unproven_disk(pool) == Some(*id)
            }
        })
        .cloned()
        .collect()
}

fn effective_schedule<'a>(record: &'a CheckRecord, default: &'a str) -> &'a str {
    if record.schedule.is_empty() {
        default
    } else {
        &record.schedule
    }
}

fn interrupted(record: &CheckRecord) -> bool {
    record
        .last_started
        .is_some_and(|s| record.last_finished.is_none_or(|f| f < s))
}

fn next_due(record: &CheckRecord, schedule: &str, now: i64) -> Option<i64> {
    let interval = interval(schedule)?;
    // Interrupted (the service stopped while it ran): due again now.
    if interrupted(record) {
        return Some(record.last_started.unwrap_or(now));
    }
    let base = record.last_started.unwrap_or(if record.first_seen > 0 {
        record.first_seen
    } else {
        now
    });
    Some(base + interval)
}

pub fn annotate(
    pools: &mut [Pool],
    durable: &Durable,
    disks: &[StorageDisk],
    now: i64,
    mut show: impl FnMut(&ManagedPool) -> Option<String>,
) {
    for pool in pools.iter_mut() {
        let Some(managed) = durable.pools.iter().find(|p| p.name == pool.name) else {
            continue;
        };
        pool.checks = checks_for(managed)
            .into_iter()
            .map(|(kind, default)| {
                let key = format!("{}/{kind}", pool.name);
                let record = durable.checks.get(&key).cloned().unwrap_or_default();
                let schedule = effective_schedule(&record, default).to_owned();
                PoolCheck {
                    kind: kind.into(),
                    next_due: next_due(&record, &schedule, now),
                    schedule,
                    running: running(&key),
                    last_started: record.last_started,
                    last_finished: record.last_finished,
                    last_result: record.last_result.clone(),
                    detail: record.detail.clone(),
                }
            })
            .collect();
        // A disk that is being repaired needs nobody to replace it.
        let repairing = matches!(
            pool.second_copy,
            Some(SecondCopy::Checking | SecondCopy::Updating)
        );
        pool.replaceable = replaceable(managed, durable, disks);
        // What the missing disk has is only there.
        if pool.kind == PoolKind::Zfs && pool.older.is_some() {
            pool.replaceable.clear();
        }
        pool.unproven_disk = durable
            .unproven_disk(managed)
            .filter(|_| !repairing)
            .or_else(|| {
                super::zfs_return::changed_disk(durable, managed)
                    .filter(|_| pool.second_copy == Some(SecondCopy::Changed))
            })
            .cloned();
        if repairing {
            pool.replaceable
                .retain(|id| replaceable(managed, &Durable::default(), disks).contains(id));
        }
        pool.not_restored = durable.not_restored.get(&pool.name).copied();
        pool.gone_files = durable.gone_files.get(&pool.name).cloned();
        // One that was started can be finished, whatever the disk says now.
        for r in durable.replacements.values() {
            if r.pool == pool.name
                && pool.disks.contains(&r.old)
                && !pool.replaceable.contains(&r.old)
            {
                pool.replaceable.push(r.old.clone());
            }
            pool.replace_interrupted |=
                r.pool == pool.name && pool.disks.contains(&r.old) && !pool_busy(&pool.name);
        }
        let min_bytes: std::collections::BTreeMap<String, u64> = pool
            .replaceable
            .iter()
            .filter_map(|old_id| {
                let old = disks.iter().find(|d| d.disk.id == *old_id);
                let min =
                    super::replace::needed_size_with(managed, old_id, old, disks, 512, || {
                        show(managed)
                    });
                (min > 0).then(|| (old_id.clone(), min))
            })
            .collect();
        pool.replaceable_min_bytes = (!min_bytes.is_empty()).then_some(min_bytes);
    }
}

/// Whether a check can run on the pool as it is now.
fn ready(pool: &ManagedPool) -> bool {
    match pool.kind {
        PoolKind::Zfs => true,
        PoolKind::Btrfs => try_run(
            "findmnt",
            &["-n", "--mountpoint", &format!("{POOL_ROOT}/{}", pool.name)],
        )
        .is_some(),
        PoolKind::Array => super::array::health(pool) == "online",
    }
}

/// Starts the checks that are due. Called by the schedule.
pub fn tick(state: &StateFiles, now: i64) {
    let durable = state.durable();
    let mut due = Vec::new();
    let mut unseen = Vec::new();
    for pool in &durable.pools {
        // Checked as part of the repair.
        let repairing =
            durable.one_copy.contains(&pool.name) && !super::mirror::unrepaired(&pool.name);
        for (kind, default) in checks_for(pool) {
            let key = format!("{}/{kind}", pool.name);
            let record = durable.checks.get(&key).cloned().unwrap_or_default();
            if record.first_seen == 0 {
                unseen.push(key);
                continue;
            }
            let schedule = effective_schedule(&record, default);
            if next_due(&record, schedule, now).is_some_and(|d| d <= now)
                && !repairing
                && durable.rebuilding_array(&pool.name).is_empty()
                && !pool_busy(&pool.name)
                && state.require_unlocked(&pool.name).is_ok()
                && ready(pool)
            {
                due.push((pool.name.clone(), kind));
            }
        }
    }
    if !unseen.is_empty() {
        let _ = state.update_durable(|s| {
            for key in &unseen {
                s.checks.entry(key.clone()).or_default().first_seen = now;
            }
            Ok(())
        });
    }
    for (pool, kind) in due {
        if let Err(e) = start(state, &pool, kind, false) {
            tracing::warn!(pool, kind, %e, "scheduled check did not start");
        }
    }
}

/// Starts a check on its own thread. `anyway`: update the parity also when a
/// lot of files are gone.
pub fn start(state: &StateFiles, pool: &str, kind: &str, anyway: bool) -> Result<(), Refusal> {
    let durable = state.durable();
    let (managed, key) = begin(state, pool, kind)?;
    let recent = |r: &CheckRecord| super::now() - r.last_started.unwrap_or(0) < 30 * 86_400;
    // A disk that isn't proven yet needs one whole check.
    let go_on = durable
        .checks
        .get(&key)
        .is_some_and(|r| interrupted(r) && recent(r))
        && !durable.one_copy.contains(pool)
        && !durable.replacements.values().any(|r| r.pool == pool)
        && durable.unproven_disk(&managed).is_none();
    let state = state.clone();
    let kind = kind.to_owned();
    std::thread::spawn(move || {
        let array = managed.array.as_ref().filter(|_| kind == "sync");
        let gone = array.filter(|_| !anyway).and_then(many_gone);
        let (result, detail) = match &gone {
            Some(gone) => {
                let count: u64 = gone.values().sum();
                let detail = format!(
                    "{count} files are gone since the last parity update. Open Pools to say if you deleted them"
                );
                ("failed", detail)
            }
            None => run_check(&managed, &kind, go_on),
        };
        if array.is_some() && (gone.is_some() || result != "failed") {
            let _ = state.update_durable(|s| {
                match gone {
                    Some(gone) => s.gone_files.insert(managed.name.clone(), gone),
                    None => s.gone_files.remove(&managed.name),
                };
                Ok(())
            });
        }
        ended(&state, &managed, &key, result, &detail);
    });
    Ok(())
}

/// Scrubs a whole btrfs mirror, waits for it, and returns its result.
pub fn scrub(state: &StateFiles, pool: &str) -> Result<&'static str, Refusal> {
    let (managed, key) = begin(state, pool, "scrub")?;
    let (result, detail) = run_check(&managed, "scrub", false);
    ended(state, &managed, &key, result, &detail);
    Ok(result)
}

/// Brings an array's parity up to date and waits for it. Interrupted, the
/// schedule starts it again.
pub(super) fn sync(state: &StateFiles, pool: &str) -> Result<(), Refusal> {
    let (managed, key) = begin(state, pool, "sync")?;
    let (result, detail) = run_check(&managed, "sync", false);
    ended(state, &managed, &key, result, &detail);
    match result {
        "ok" => Ok(()),
        _ => Err(Refusal("parity-sync-failed", name_disks(&managed, &detail))),
    }
}

/// Claims the pool for a check and saves that it started.
fn begin(state: &StateFiles, pool: &str, kind: &str) -> Result<(ManagedPool, String), Refusal> {
    let durable = state.durable();
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .cloned()
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    if !checks_for(&managed).iter().any(|(k, _)| *k == kind) {
        return Err(Refusal(
            "request-invalid",
            format!("{pool} has no {kind} check"),
        ));
    }
    // SnapRAID would take the files that aren't back yet for deleted ones, and
    // forget how to rebuild them.
    if !durable.rebuilding_array(pool).is_empty() {
        return Err(Refusal(
            "pool-unavailable",
            format!(
                "some files of {pool} are not back on the new disk yet. Finish replacing the disk first"
            ),
        ));
    }
    if pool_busy(pool) || !claim(&format!("{pool}/{kind}")) {
        return Err(Refusal(
            "operation-running",
            format!("{pool} is busy with another check or a replacement"),
        ));
    }
    let key = format!("{pool}/{kind}");
    let started = super::now();
    if let Err(e) = state.update_durable(|s| {
        let record = s.checks.entry(key.clone()).or_default();
        record.last_started = Some(started);
        if record.first_seen == 0 {
            record.first_seen = started;
        }
        Ok(())
    }) {
        release(&key);
        return Err(e);
    }
    Ok((managed, key))
}

fn ended(state: &StateFiles, pool: &ManagedPool, key: &str, result: &str, detail: &str) {
    if pool.kind == PoolKind::Btrfs {
        super::replace::checked(state, &pool.name, result == "ok");
    }
    let detail = name_disks(pool, detail);
    tracing::info!(check = key, result, detail, "check finished");
    let _ = state.update_durable(|s| {
        let record = s.checks.entry(key.to_owned()).or_default();
        record.last_finished = Some(super::now());
        if result != "failed" {
            record.last_ok = record.last_finished;
        }
        record.last_result = Some(result.to_owned());
        record.detail = detail.clone();
        Ok(())
    });
    release(key);
}

/// SnapRAID names an array's disks `d1`, `d2`…; the dashboard names them by
/// serial.
pub fn name_disks(pool: &ManagedPool, text: &str) -> String {
    let Some(array) = &pool.array else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    for (i, disk) in array.disks.iter().enumerate().rev() {
        let serial = disk.id.strip_prefix("serial-").unwrap_or(&disk.id);
        out = out.replace(&format!("'d{}'", i + 1), serial);
    }
    out
}

/// Runs a command, returning whether it succeeded and its output.
pub(super) fn capture(program: &str, args: &[&str]) -> (bool, String) {
    match Command::new(program).args(args).env("LC_ALL", "C").output() {
        Ok(o) => (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        ),
        Err(e) => (false, format!("{program}: {e}")),
    }
}

pub(super) fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Goes on with an interrupted scrub of a Btrfs pool. `None` when it has to
/// start again.
fn resume_scrub(path: &str) -> Option<(&'static str, String)> {
    // `resume` leaves out a disk that was added since.
    let (ok, before) = capture("btrfs", &["scrub", "status", "-d", path]);
    if !ok || before.contains("no stats available") {
        return None;
    }
    let (_, out) = capture("btrfs", &["scrub", "resume", "-B", path]);
    if out.contains("nothing to resume") {
        return None;
    }
    // With what it found before the interruption.
    let (_, status) = capture("btrfs", &["scrub", "status", "-R", path]);
    if !status
        .lines()
        .any(|l| l.split_whitespace().eq(["Status:", "finished"]))
    {
        return Some(("failed", last_lines(&out, 3)));
    }
    Some(btrfs_result(&status))
}

/// Runs one check to the end: (`ok`/`repaired`/`failed`, what it found).
/// `go_on`: an interrupted one may go on where it stopped.
fn run_check(pool: &ManagedPool, kind: &str, go_on: bool) -> (&'static str, String) {
    match (pool.kind, kind) {
        (PoolKind::Zfs, _) => {
            let (ok, out) = capture("zpool", &["scrub", "-w", &pool.name]);
            // A scrub that was already running (after a restart): wait for it.
            if !ok && out.contains("currently scrubbing") {
                let _ = capture("zpool", &["wait", "-t", "scrub", &pool.name]);
            } else if !ok {
                return ("failed", last_lines(&out, 3));
            }
            let (_, status) = capture("zpool", &["status", &pool.name]);
            zfs_result(&status)
        }
        (PoolKind::Btrfs, _) => {
            let path = format!("{POOL_ROOT}/{}", pool.name);
            if go_on && let Some(result) = resume_scrub(&path) {
                return result;
            }
            let (_, out) = capture("btrfs", &["scrub", "start", "-B", "-R", &path]);
            btrfs_result(&out)
        }
        // Never let SnapRAID write into an empty mount point on the system
        // disk.
        (PoolKind::Array, _) if unmounted(pool).is_some() => (
            "failed",
            format!(
                "Disk {} is not mounted.",
                unmounted(pool).unwrap_or_default()
            ),
        ),
        (PoolKind::Array, "sync") => {
            let (ok, out) = snapraid(&["sync"]);
            if ok {
                ("ok", String::new())
            } else {
                ("failed", last_lines(&out, 4))
            }
        }
        (PoolKind::Array, _) => {
            let (ok, out) = snapraid(&["scrub", "-p", "8", "-o", "10"]);
            if ok && !out.contains("DANGER") {
                ("ok", String::new())
            } else {
                ("failed", last_lines(&out, 4))
            }
        }
    }
}

/// SnapRAID's own words for a name in its log.
pub(super) fn unescape(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('d') => out.push(':'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push(c),
            },
            _ => out.push(c),
        }
    }
    out
}

// SnapRAID itself only stops when all files on a disk disappear; flag unusually large deletions earlier.
fn many_gone(array: &super::state::ArrayConfig) -> Option<std::collections::BTreeMap<String, u64>> {
    let log = format!("{SNAPRAID_STATE}/diff.log");
    let _ = std::fs::remove_file(&log);
    let _ = snapraid(&["-l", &log, "diff"]);
    let said = std::fs::read(&log).ok()?;
    let gone = gone_by_slot(&String::from_utf8_lossy(&said))?;
    let disks = array.disks.iter().enumerate();
    let by_id = disks.filter_map(|(n, disk)| {
        let count = gone.get(&format!("d{}", n + 1))?;
        Some((disk.id.clone(), *count))
    });
    Some(by_id.collect())
}

/// [`many_gone`] from what `snapraid diff` logged, by SnapRAID's disk names.
fn gone_by_slot(log: &str) -> Option<std::collections::BTreeMap<String, u64>> {
    let count = |name: &str| {
        let start = format!("summary:{name}:");
        log.lines()
            .find_map(|l| l.strip_prefix(&start)?.parse::<u64>().ok())
    };
    let removed = count("removed")?;
    let known: u64 = ["equal", "removed", "updated", "moved"]
        .iter()
        .filter_map(|name| count(name))
        .sum();
    if removed < 100 || removed * 5 <= known {
        return None;
    }
    let mut gone = std::collections::BTreeMap::new();
    for line in log.lines() {
        if let Some((slot, _)) = line
            .strip_prefix("scan:remove:")
            .and_then(|rest| rest.split_once(':'))
        {
            *gone.entry(slot.to_owned()).or_default() += 1;
        }
    }
    Some(gone)
}

fn not_restored_path(pool: &str) -> String {
    format!("{SNAPRAID_STATE}/not-restored-{pool}.txt")
}

/// The files that could not be brought back to a pool, one on each line.
fn not_restored(pool: &str) -> String {
    let bytes = std::fs::read(not_restored_path(pool)).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Keeps the files that could not be brought back until somebody has seen the
/// list.
pub(super) fn keep_not_restored(
    state: &StateFiles,
    pool: &str,
    lost: &[String],
) -> Result<(), Refusal> {
    let before = not_restored(pool);
    let mut all: BTreeSet<String> = before.lines().map(str::to_owned).collect();
    all.extend(lost.iter().map(|file| file.replace('\n', "\\n")));
    let list = all
        .iter()
        .fold(String::new(), |list, file| list + file + "\n");
    super::pools::write_unit(&not_restored_path(pool), &list)?;
    state.update_durable(|s| {
        s.not_restored.insert(pool.to_owned(), all.len() as u64);
        Ok(())
    })
}

/// `array-not-restored`: the files that could not be brought back to a pool.
pub struct NotRestored {
    pub state: StateFiles,
}

impl crate::query::Query for NotRestored {
    fn name(&self) -> &'static str {
        "array-not-restored"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = param_str(params, "pool")?;
        if !self.state.durable().not_restored.contains_key(pool) {
            return Err(Refusal("pool-not-found", pool.into()));
        }
        Ok(json!({ "files": not_restored(pool) }))
    }
}

/// `array-not-restored-dismiss`: `{pool}`. Removes the list; the files are not
/// touched.
pub struct DismissNotRestored {
    pub state: StateFiles,
}

impl Provider for DismissNotRestored {
    fn name(&self) -> &'static str {
        "array-not-restored-dismiss"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = param_str(params, "pool")?;
        if !self.state.durable().not_restored.contains_key(pool) {
            return Err(Refusal("pool-not-found", pool.into()));
        }
        Ok(json!({ "pool": pool }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let pool = param_str(&plan, "pool")?;
            state.update_durable(|s| {
                s.not_restored.remove(pool);
                Ok(())
            })?;
            let _ = std::fs::remove_file(not_restored_path(pool));
            Ok(json!({ "pool": pool }))
        })
    }
}

/// The serial of an array disk (data or parity) that is not mounted.
fn unmounted(pool: &ManagedPool) -> Option<String> {
    let array = pool.array.as_ref()?;
    array
        .disks
        .iter()
        .chain(
            array
                .parity_disk
                .iter()
                .filter(|_| array.parity_mode == "snapraid"),
        )
        .find(|d| super::array::verify_mount(d).is_err())
        .map(|d| d.id.strip_prefix("serial-").unwrap_or(&d.id).to_owned())
}

pub fn zfs_result(status: &str) -> (&'static str, String) {
    let field = |name: &str| {
        status.lines().find_map(|l| {
            l.trim()
                .strip_prefix(name)
                .map(|rest| rest.trim().to_owned())
        })
    };
    let state = field("state:").unwrap_or_default();
    let scan = field("scan:").unwrap_or_default();
    let words: Vec<&str> = scan.split_whitespace().collect();
    let after = |w: &str| {
        words
            .iter()
            .position(|x| *x == w)
            .and_then(|i| words.get(i + 1).copied())
    };
    let repaired = after("repaired").unwrap_or("0B");
    let errors: u64 = after("with").and_then(|n| n.parse().ok()).unwrap_or(0);
    if errors > 0 {
        (
            "failed",
            format!("{errors} unrepairable errors; pool {state}"),
        )
    } else if state != "ONLINE" {
        ("failed", format!("pool {state}"))
    } else if repaired != "0B" && repaired != "0" {
        ("repaired", format!("{repaired} repaired"))
    } else {
        ("ok", String::new())
    }
}

/// Reads `btrfs scrub start -B -R`: corrected and uncorrectable errors.
pub fn btrfs_result(output: &str) -> (&'static str, String) {
    let count = |name: &str| -> u64 {
        output
            .lines()
            .filter_map(|l| l.trim().strip_prefix(name))
            .filter_map(|v| v.trim_start_matches(':').trim().parse::<u64>().ok())
            .sum()
    };
    let uncorrectable = count("uncorrectable_errors");
    let corrected = count("corrected_errors");
    if !output.contains("uncorrectable_errors")
        || output.contains("aborted")
        || output.contains("interrupted")
    {
        ("failed", last_lines(output, 3))
    } else if uncorrectable > 0 {
        (
            "failed",
            format!("{uncorrectable} uncorrectable errors, {corrected} corrected"),
        )
    } else if corrected > 0 {
        ("repaired", format!("{corrected} errors corrected"))
    } else {
        ("ok", String::new())
    }
}

fn check_params<'a>(
    state: &StateFiles,
    params: &'a Value,
) -> Result<(&'a str, &'a str, ManagedPool), Refusal> {
    let pool = param_str(params, "pool")?;
    let kind = param_str(params, "kind")?;
    let managed = state
        .durable()
        .pools
        .into_iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    if !checks_for(&managed).iter().any(|(k, _)| *k == kind) {
        return Err(Refusal(
            "request-invalid",
            format!("{pool} has no {kind} check"),
        ));
    }
    Ok((pool, kind, managed))
}

/// `pool-check-set`: `{pool, kind, schedule}`.
pub struct CheckSchedule {
    pub state: StateFiles,
}

impl Provider for CheckSchedule {
    fn name(&self) -> &'static str {
        "pool-check-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (pool, kind, _) = check_params(&self.state, params)?;
        let schedule = param_str(params, "schedule")?;
        if !["daily", "weekly", "monthly", "off"].contains(&schedule) {
            return Err(Refusal(
                "request-invalid",
                "schedule is daily, weekly, monthly or off".into(),
            ));
        }
        Ok(json!({ "pool": pool, "kind": kind, "schedule": schedule }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let key = format!(
                "{}/{}",
                param_str(&plan, "pool")?,
                param_str(&plan, "kind")?
            );
            let schedule = param_str(&plan, "schedule")?.to_owned();
            state.update_durable(|s| {
                let record = s.checks.entry(key).or_default();
                record.schedule = schedule.clone();
                if record.first_seen == 0 {
                    record.first_seen = super::now();
                }
                Ok(())
            })?;
            Ok(json!({ "schedule": schedule }))
        })
    }
}

/// `pool-check-run`: `{pool, kind, anyway?}`. Starts the check now; it runs on.
/// `anyway` updates the parity also when a lot of files are gone.
pub struct CheckNow {
    pub state: StateFiles,
}

impl Provider for CheckNow {
    fn name(&self) -> &'static str {
        "pool-check-run"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (pool, kind, managed) = check_params(&self.state, params)?;
        self.state.require_unlocked(pool)?;
        if pool_busy(pool) {
            return Err(Refusal(
                "operation-running",
                format!("{pool} is busy with another check or a replacement"),
            ));
        }
        if !ready(&managed) {
            return Err(Refusal(
                "pool-unavailable",
                format!("{pool} is not available to check"),
            ));
        }
        Ok(json!({ "pool": pool, "kind": kind, "anyway": params["anyway"] == true }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let pool = param_str(&plan, "pool")?.to_owned();
            let kind = param_str(&plan, "kind")?.to_owned();
            let anyway = plan["anyway"] == true;
            tokio::task::spawn_blocking(move || start(&state, &pool, &kind, anyway))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))??;
            Ok(json!({ "started": true }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parity_waits_until_a_replaced_disk_is_complete() {
        let temp = tempfile::tempdir().unwrap();
        let state = StateFiles::new(temp.path().join("durable"), temp.path().join("runtime"));
        let pool = json!({
            "name": "waits", "kind": "array", "layout": "single", "disks": ["old", "other"],
            "array": { "source": "unraid", "disks": [], "parityMode": "snapraid" },
        });
        state
            .update_durable(|s| {
                s.pools
                    .push(serde_json::from_value(pool).expect("an array"));
                let attempt = json!({ "pool": "waits", "old": "old", "partition": "p" });
                let attempt = serde_json::from_value(attempt).expect("an attempt");
                s.replacements.insert("new".into(), attempt);
                Ok(())
            })
            .unwrap();
        for kind in ["sync", "scrub"] {
            assert_eq!(
                begin(&state, "waits", kind).unwrap_err().0,
                "pool-unavailable"
            );
        }
        let gone = |equal: u32, removed: usize| {
            let files = "scan:remove:d2:photos/a.jpg\n".repeat(removed);
            gone_by_slot(&format!(
                "{files}summary:equal:{equal}\nsummary:removed:{removed}\n"
            ))
        };
        assert!(gone(120, 99).is_none());
        assert!(gone(900, 100).is_none());
        assert_eq!(gone(120, 100).unwrap()["d2"], 100);
    }
}
