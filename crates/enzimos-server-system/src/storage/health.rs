//! Pool health: scheduled checks and which disks can be replaced.
//!
//! Every redundant pool has checks: ZFS and btrfs pools a scrub, arrays with
//! SnapRAID parity a sync (parity brought up to date) and a scrub (part of
//! the parity verified against the files). Each has a schedule; the first run
//! is one interval after the check was first seen. A check runs on its own
//! thread, so a scrub that takes hours blocks no operation, and its result is
//! recorded for the dashboard, which notifies about failures.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Mutex;

use enzimos_server_protocol::{DiskHealth, Pool, PoolCheck, PoolKind, PoolLayout, StorageDisk};
use serde_json::{Value, json};

use super::state::{CheckRecord, Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, param_str, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

const DAY: i64 = 24 * 60 * 60;
const SNAPRAID_CONF: &str = "/etc/snapraid.conf";

/// Checks running now, and pools a replacement is working on: `pool/kind`
/// and `pool/replace`.
static BUSY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Marks `key` busy; false when it already is.
pub fn claim(key: &str) -> bool {
    BUSY.lock().expect("busy lock").insert(key.to_owned())
}

pub fn release(key: &str) {
    BUSY.lock().expect("busy lock").remove(key);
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

/// The member disks to offer for replacement: missing, or reporting SMART
/// trouble. Only for pools that can rebuild them.
pub fn replaceable(pool: &ManagedPool, disks: &[StorageDisk]) -> Vec<String> {
    if !redundant(pool) {
        return Vec::new();
    }
    pool.disks
        .iter()
        .filter(|id| match disks.iter().find(|d| &d.disk.id == *id) {
            None => true,
            Some(d) => matches!(d.disk.health, DiskHealth::Attention | DiskHealth::Failing),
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

fn next_due(record: &CheckRecord, schedule: &str, now: i64) -> Option<i64> {
    let interval = interval(schedule)?;
    // Interrupted (the service stopped while it ran): due again now.
    if record
        .last_started
        .is_some_and(|s| record.last_finished.is_none_or(|f| f < s))
    {
        return Some(record.last_started.unwrap_or(now));
    }
    let base = record.last_started.unwrap_or(if record.first_seen > 0 {
        record.first_seen
    } else {
        now
    });
    Some(base + interval)
}

/// Fills in the dashboard's view of each pool's checks and replaceable
/// disks.
pub fn annotate(pools: &mut [Pool], durable: &Durable, disks: &[StorageDisk], now: i64) {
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
        pool.replaceable = replaceable(managed, disks);
        let min_bytes: std::collections::BTreeMap<String, u64> = pool
            .replaceable
            .iter()
            .filter_map(|old_id| {
                let old = disks.iter().find(|d| d.disk.id == *old_id);
                let min = super::replace::needed_size(managed, old_id, old, disks, 512);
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
        for (kind, default) in checks_for(pool) {
            let key = format!("{}/{kind}", pool.name);
            let record = durable.checks.get(&key).cloned().unwrap_or_default();
            if record.first_seen == 0 {
                unseen.push(key);
                continue;
            }
            let schedule = effective_schedule(&record, default);
            if next_due(&record, schedule, now).is_some_and(|d| d <= now)
                && !pool_busy(&pool.name)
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
        if let Err(e) = start(state, &pool, kind) {
            tracing::warn!(pool, kind, %e, "scheduled check did not start");
        }
    }
}

/// Starts a check on its own thread.
pub fn start(state: &StateFiles, pool: &str, kind: &str) -> Result<(), Refusal> {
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
    let state = state.clone();
    let kind = kind.to_owned();
    std::thread::spawn(move || {
        let (result, detail) = run_check(&managed, &kind);
        let detail = name_disks(&managed, &detail);
        tracing::info!(pool = managed.name, kind, result, detail, "check finished");
        let _ = state.update_durable(|s| {
            let record = s.checks.entry(key.clone()).or_default();
            record.last_finished = Some(super::now());
            record.last_result = Some(result.to_owned());
            record.detail = detail.clone();
            Ok(())
        });
        release(&key);
    });
    Ok(())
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
fn capture(program: &str, args: &[&str]) -> (bool, String) {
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

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Runs one check to the end: (`ok`/`repaired`/`failed`, what it found).
fn run_check(pool: &ManagedPool, kind: &str) -> (&'static str, String) {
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
            let (ok, out) = capture("snapraid", &["--conf", SNAPRAID_CONF, "sync"]);
            if ok {
                ("ok", String::new())
            } else {
                ("failed", last_lines(&out, 4))
            }
        }
        (PoolKind::Array, _) => {
            let (ok, out) = capture(
                "snapraid",
                &["--conf", SNAPRAID_CONF, "scrub", "-p", "8", "-o", "10"],
            );
            if ok && !out.contains("DANGER") {
                ("ok", String::new())
            } else {
                ("failed", last_lines(&out, 4))
            }
        }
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
        .find(|d| try_run("findmnt", &["-n", "--mountpoint", &d.mount]).is_none())
        .map(|d| d.id.strip_prefix("serial-").unwrap_or(&d.id).to_owned())
}

/// Reads `zpool status`: the last scan's repairs and errors, and the pool's
/// state.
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
    if !output.contains("uncorrectable_errors") {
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

/// `pool-check-run`: `{pool, kind}`. Starts the check now; it runs on.
pub struct CheckNow {
    pub state: StateFiles,
}

impl Provider for CheckNow {
    fn name(&self) -> &'static str {
        "pool-check-run"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let (pool, kind, managed) = check_params(&self.state, params)?;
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
        Ok(json!({ "pool": pool, "kind": kind }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let pool = param_str(&plan, "pool")?.to_owned();
            let kind = param_str(&plan, "kind")?.to_owned();
            tokio::task::spawn_blocking(move || start(&state, &pool, &kind))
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
    fn snapraid_disk_names_become_serials() {
        let disk = |n: usize| super::super::state::ArrayDisk {
            id: format!("serial-UNRD{n}"),
            by_id: String::new(),
            filesystem: "xfs".into(),
            size_bytes: 1,
            mount: String::new(),
            encrypted: false,
            key: String::new(),
            mapper: String::new(),
        };
        let pool = ManagedPool {
            name: "tower".into(),
            kind: PoolKind::Array,
            layout: PoolLayout::Snapraid,
            disks: vec![],
            uuid: String::new(),
            datasets: vec![],
            array: Some(super::super::state::ArrayConfig {
                source: "unraid".into(),
                disks: (1..=11).map(disk).collect(),
                parity_mode: "snapraid".into(),
                parity_disk: None,
            }),
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        };
        assert_eq!(
            name_disks(&pool, "Disk 'd2' is not mounted. Disk 'd11' too."),
            "Disk UNRD2 is not mounted. Disk UNRD11 too."
        );
    }

    #[test]
    fn zfs_scrub_results() {
        let ok = "  pool: tank\n state: ONLINE\n  scan: scrub repaired 0B in 00:00:02 with 0 errors on Wed Dec 16 2026\n";
        assert_eq!(zfs_result(ok), ("ok", String::new()));
        let repaired = ok.replace("repaired 0B", "repaired 1.50M");
        assert_eq!(zfs_result(&repaired), ("repaired", "1.50M repaired".into()));
        let bad = ok.replace("with 0 errors", "with 3 errors");
        assert_eq!(zfs_result(&bad).0, "failed");
        let degraded = ok.replace("ONLINE", "DEGRADED");
        assert_eq!(zfs_result(&degraded), ("failed", "pool DEGRADED".into()));
    }

    #[test]
    fn btrfs_scrub_results() {
        let out = "scrub device /dev/sdb (id 1) done\n\tread_errors: 0\n\tcsum_errors: 0\n\tcorrected_errors: 0\n\tuncorrectable_errors: 0\nscrub device /dev/sdc (id 2) done\n\tcorrected_errors: 0\n\tuncorrectable_errors: 0\n";
        assert_eq!(btrfs_result(out), ("ok", String::new()));
        let fixed = out.replacen("corrected_errors: 0", "corrected_errors: 4", 1);
        assert_eq!(
            btrfs_result(&fixed),
            ("repaired", "4 errors corrected".into())
        );
        let lost = out.replacen("uncorrectable_errors: 0", "uncorrectable_errors: 2", 1);
        assert_eq!(btrfs_result(&lost).0, "failed");
        assert_eq!(btrfs_result("ERROR: not a btrfs filesystem").0, "failed");
    }

    #[test]
    fn schedules_wait_one_interval_and_rerun_interrupted_checks() {
        let fresh = CheckRecord {
            first_seen: 1000,
            ..Default::default()
        };
        assert_eq!(next_due(&fresh, "weekly", 5000), Some(1000 + 7 * DAY));
        assert_eq!(next_due(&fresh, "off", 5000), None);
        let done = CheckRecord {
            first_seen: 1000,
            last_started: Some(2000),
            last_finished: Some(2100),
            ..Default::default()
        };
        assert_eq!(next_due(&done, "daily", 5000), Some(2000 + DAY));
        let interrupted = CheckRecord {
            last_finished: Some(1500),
            ..done
        };
        assert_eq!(next_due(&interrupted, "daily", 5000), Some(2000));
        assert!(claim("t/scrub"));
        assert!(!claim("t/scrub"));
        assert!(pool_busy("t"));
        release("t/scrub");
        assert!(!pool_busy("t"));
    }
}
