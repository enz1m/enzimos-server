//! Scheduled snapshots with retention, and manual ones.
//!
//! Automatic snapshots are named `auto-<kind>-<UTC time>`, so names stay
//! unique across daylight-saving changes; the schedule only ever removes
//! snapshots with that prefix, so manual snapshots and the ones taken before
//! an adoption are never pruned. Periods follow the server's time zone: local
//! hours, days, ISO weeks (from Monday) and calendar months. A day of 23 or 25
//! hours still gets exactly one daily snapshot, and a repeated hour in autumn
//! counts as its own hour.

mod lifecycle;

use std::collections::BTreeSet;

use enzimos_server_protocol::{PoolKind, Snapshot, SnapshotPolicy, SnapshotSize};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
pub use lifecycle::DatasetChange;
use serde_json::{Value, json};

use super::state::{Durable, StateFiles};
use super::{POOL_ROOT, param_str, run, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Hourly, Kind::Daily, Kind::Weekly, Kind::Monthly];

    fn name(self) -> &'static str {
        match self {
            Kind::Hourly => "hourly",
            Kind::Daily => "daily",
            Kind::Weekly => "weekly",
            Kind::Monthly => "monthly",
        }
    }

    fn keep(self, policy: &SnapshotPolicy) -> u32 {
        match self {
            Kind::Hourly => policy.hourly,
            Kind::Daily => policy.daily,
            Kind::Weekly => policy.weekly,
            Kind::Monthly => policy.monthly,
        }
    }

    /// The start of the period that contains `t`, in time zone `tz`.
    pub fn period_start(self, t: i64, tz: &TimeZone) -> i64 {
        let Ok(at) = Timestamp::from_second(t) else {
            return t;
        };
        if self == Kind::Hourly {
            // Local hours begin where the local clock shows :00 at this
            // instant's offset; zone offsets are whole quarter hours.
            let offset = i64::from(tz.to_offset(at).seconds());
            return t - (t + offset).rem_euclid(3_600);
        }
        let date = at.to_zoned(tz.clone()).date();
        let first = match self {
            Kind::Daily => Some(date),
            Kind::Weekly => date
                .checked_sub(i64::from(date.weekday().to_monday_zero_offset()).days())
                .ok(),
            Kind::Monthly => Some(date.first_of_month()),
            Kind::Hourly => unreachable!(),
        };
        // `to_zoned` moves past a midnight that does not exist that day.
        first
            .and_then(|d| d.to_zoned(tz.clone()).ok())
            .map_or(t, |z| z.timestamp().as_second())
    }
}

/// Howard Hinnant's civil-from-days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `auto-daily-20261215T220000Z`.
pub fn auto_name(kind: Kind, t: i64) -> String {
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!(
        "auto-{}-{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        kind.name(),
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// The kind and time of an automatic snapshot name.
pub fn parse_auto(name: &str) -> Option<(Kind, i64)> {
    let rest = name.strip_prefix("auto-")?;
    let (kind, stamp) = rest.split_once('-')?;
    let kind = Kind::ALL.into_iter().find(|k| k.name() == kind)?;
    let b = stamp.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (hh, mm, ss) = (num(9..11)?, num(11..13)?, num(13..15)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    Some((
        kind,
        days_from_civil(y, m as u32, d as u32) * 86_400 + hh * 3600 + mm * 60 + ss,
    ))
}

/// What one tick does to one dataset.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickPlan {
    pub create: Vec<String>,
    pub destroy: Vec<String>,
}

/// Decides which automatic snapshots to take and remove at `now`, given the
/// names of the dataset's snapshots. Pure, so it can be tested across time.
pub fn plan_tick(
    now: i64,
    tz: &TimeZone,
    policy: &SnapshotPolicy,
    existing: &[String],
) -> TickPlan {
    let mut plan = TickPlan::default();
    for kind in Kind::ALL {
        let keep = kind.keep(policy) as usize;
        let mut ours: Vec<(i64, &String)> = existing
            .iter()
            .filter_map(|n| {
                parse_auto(n)
                    .filter(|(k, _)| *k == kind)
                    .map(|(_, t)| (t, n))
            })
            .collect();
        ours.sort_by(|a, b| b.cmp(a));
        let mut kept = 0;
        if keep > 0
            && !ours
                .iter()
                .any(|(t, _)| *t >= kind.period_start(now, tz) && *t <= now)
        {
            plan.create.push(auto_name(kind, now));
            kept = 1;
        }
        for (_, name) in ours {
            // Snapshots dated in the future (a clock that went back) count as
            // the newest and are kept until they age out of the count.
            if kept < keep {
                kept += 1;
            } else {
                plan.destroy.push(name.clone());
            }
        }
    }
    plan
}

fn pool_kind(durable: &Durable, dataset: &str) -> Option<PoolKind> {
    let pool = dataset.split_once('/')?.0;
    durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .map(|p| p.kind)
}

fn btrfs_snapshot_dir(dataset: &str) -> String {
    let (pool, name) = dataset.split_once('/').unwrap_or((dataset, ""));
    format!("{POOL_ROOT}/{pool}/.snapshots/{name}")
}

/// Snapshot names of a dataset, with creation times.
pub fn list_snapshots(durable: &Durable, dataset: &str) -> Vec<(String, i64)> {
    match pool_kind(durable, dataset) {
        Some(PoolKind::Zfs) => try_run(
            "zfs",
            &[
                "list",
                "-H",
                "-p",
                "-d",
                "1",
                "-t",
                "snapshot",
                "-o",
                "name,creation",
                dataset,
            ],
        )
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (name, created) = l.split_once('\t')?;
            let short = name.strip_prefix(dataset)?.strip_prefix('@')?;
            // An automatic snapshot is dated by its schedule, as on btrfs.
            let created =
                parse_auto(short).map_or_else(|| created.trim().parse().unwrap_or(0), |(_, t)| t);
            Some((short.to_owned(), created))
        })
        .collect(),
        Some(PoolKind::Btrfs) => btrfs_history(dataset),
        Some(PoolKind::Array) | None => Vec::new(),
    }
}

// A snapshot inherits the source directory mtime. Only the subvolume's
// creation time distinguishes versions after edits inside an existing file.
fn btrfs_history(dataset: &str) -> Vec<(String, i64)> {
    let Some((pool, name)) = dataset.split_once('/') else {
        return Vec::new();
    };
    btrfs_rows(pool)
        .lines()
        .filter_map(|line| btrfs_entry(line, name))
        .collect()
}

fn btrfs_rows(pool: &str) -> String {
    let Ok(output) = std::process::Command::new("btrfs")
        .args([
            "subvolume",
            "list",
            "-s",
            "-r",
            &format!("{POOL_ROOT}/{pool}"),
        ])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
    else {
        return String::new();
    };
    if !output.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn btrfs_entry(line: &str, dataset: &str) -> Option<(String, i64)> {
    let (_, tail) = line.strip_prefix("ID ")?.split_once(" otime ")?;
    let (created, path) = tail.split_once(" path ")?;
    let name = path
        .strip_prefix(".snapshots/")?
        .strip_prefix(dataset)?
        .strip_prefix('/')?;
    if name.starts_with('.') || crate::files::valid_name(name).is_err() {
        return None;
    }
    let time = if let Some((_, time)) = parse_auto(name) {
        time
    } else {
        jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", created)
            .ok()?
            .to_zoned(TimeZone::UTC)
            .ok()?
            .timestamp()
            .as_second()
    };
    Some((name.into(), time))
}

fn create_snapshot(kind: PoolKind, dataset: &str, name: &str) -> Result<(), Refusal> {
    match kind {
        PoolKind::Zfs => run(
            "snapshot-failed",
            "zfs",
            &["snapshot", &format!("{dataset}@{name}")],
        )
        .map(drop),
        PoolKind::Btrfs => {
            let dir = btrfs_snapshot_dir(dataset);
            std::fs::create_dir_all(&dir).map_err(|e| Refusal("snapshot-failed", e.to_string()))?;
            run(
                "snapshot-failed",
                "btrfs",
                &[
                    "subvolume",
                    "snapshot",
                    "-r",
                    &format!("{POOL_ROOT}/{dataset}"),
                    &format!("{dir}/{name}"),
                ],
            )
            .map(drop)
        }
        PoolKind::Array => Err(array_refusal()),
    }
}

fn destroy_snapshot(kind: PoolKind, dataset: &str, name: &str) -> Result<(), Refusal> {
    // Only automatic snapshots are ever destroyed here.
    if parse_auto(name).is_none() {
        return Err(Refusal("internal", format!("refusing to remove {name}")));
    }
    match kind {
        PoolKind::Zfs => run(
            "snapshot-failed",
            "zfs",
            &["destroy", &format!("{dataset}@{name}")],
        )
        .map(drop),
        PoolKind::Btrfs => run(
            "snapshot-failed",
            "btrfs",
            &[
                "subvolume",
                "delete",
                &format!("{}/{name}", btrfs_snapshot_dir(dataset)),
            ],
        )
        .map(drop),
        PoolKind::Array => Err(array_refusal()),
    }
}

/// An array's disks are plain file systems without snapshots.
fn array_refusal() -> Refusal {
    Refusal(
        "pool-unsupported",
        "an array has no snapshots: its disks are plain file systems".into(),
    )
}

/// Runs the schedule once for every dataset with a policy. Returns what it
/// did, per dataset.
pub fn tick(state: &StateFiles, now: i64) -> Value {
    let durable = state.durable();
    let tz = crate::timezone::current();
    let mut report = serde_json::Map::new();
    for (dataset, policy) in &durable.snapshot_policies {
        let Some(kind) = pool_kind(&durable, dataset) else {
            continue;
        };
        let existing: Vec<String> = list_snapshots(&durable, dataset)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        let plan = plan_tick(now, &tz, policy, &existing);
        let mut errors = Vec::new();
        for name in &plan.create {
            if let Err(e) = create_snapshot(kind, dataset, name) {
                errors.push(e.to_string());
            }
        }
        for name in &plan.destroy {
            if let Err(e) = destroy_snapshot(kind, dataset, name) {
                errors.push(e.to_string());
            }
        }
        if (!plan.create.is_empty() || !plan.destroy.is_empty())
            && let Err(e) = super::shadow::sync(state)
        {
            errors.push(e.to_string());
        }
        if !errors.is_empty() {
            tracing::error!(dataset, ?errors, "snapshot schedule");
        }
        report.insert(
            dataset.clone(),
            json!({ "created": plan.create, "removed": plan.destroy, "errors": errors }),
        );
    }
    Value::Object(report)
}

fn known_dataset(durable: &Durable, dataset: &str) -> Result<PoolKind, Refusal> {
    let (pool, name) = dataset
        .split_once('/')
        .filter(|(p, n)| valid_name(p) && valid_name(n))
        .ok_or_else(|| Refusal("request-invalid", "dataset is pool/name".into()))?;
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    let exists = match managed.kind {
        PoolKind::Array => return Err(array_refusal()),
        PoolKind::Btrfs => managed.datasets.iter().any(|d| d == dataset),
        PoolKind::Zfs => try_run("zfs", &["list", "-H", "-o", "name", dataset])
            .is_some_and(|o| o.trim() == dataset),
    };
    if !exists {
        return Err(Refusal("dataset-not-found", format!("{pool}/{name}")));
    }
    Ok(managed.kind)
}

/// `snapshot-policy-set`: `{dataset, policy: {hourly, daily, weekly, monthly}}`,
/// or `datasets` for the same policy on several at once.
pub struct PolicySet {
    pub state: StateFiles,
}

impl Provider for PolicySet {
    fn name(&self) -> &'static str {
        "snapshot-policy-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let datasets: BTreeSet<String> = if params["datasets"].is_null() {
            [param_str(params, "dataset")?.to_owned()].into()
        } else {
            serde_json::from_value(params["datasets"].clone())
                .ok()
                .filter(|d: &BTreeSet<String>| !d.is_empty())
                .ok_or_else(|| Refusal("request-invalid", "datasets is a list of names".into()))?
        };
        let policy: SnapshotPolicy =
            serde_json::from_value(params["policy"].clone()).map_err(|_| {
                Refusal(
                    "request-invalid",
                    "policy is {hourly, daily, weekly, monthly}".into(),
                )
            })?;
        if [policy.hourly, policy.daily, policy.weekly, policy.monthly]
            .iter()
            .any(|n| *n > 1000)
        {
            return Err(Refusal(
                "request-invalid",
                "keep at most 1000 of each".into(),
            ));
        }
        let durable = self.state.durable();
        let mut previous = serde_json::Map::new();
        for dataset in &datasets {
            known_dataset(&durable, dataset)?;
            if let Some(old) = durable.snapshot_policies.get(dataset) {
                previous.insert(dataset.clone(), json!(old));
            }
        }
        Ok(json!({ "datasets": datasets, "policy": policy, "previous": previous }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let invalid = |e: serde_json::Error| Refusal("plan-invalid", e.to_string());
            let datasets: BTreeSet<String> =
                serde_json::from_value(plan["datasets"].clone()).map_err(invalid)?;
            let policy: SnapshotPolicy =
                serde_json::from_value(plan["policy"].clone()).map_err(invalid)?;
            state.update_durable(|s| {
                for dataset in &datasets {
                    if policy == SnapshotPolicy::default() {
                        s.snapshot_policies.remove(dataset);
                    } else {
                        s.snapshot_policies.insert(dataset.clone(), policy);
                    }
                }
                Ok(())
            })?;
            Ok(json!({ "datasets": datasets, "policy": policy }))
        })
    }
}

/// `snapshot-create`: `{dataset, name}` takes a manual snapshot.
pub struct SnapshotCreate {
    pub state: StateFiles,
}

impl Provider for SnapshotCreate {
    fn name(&self) -> &'static str {
        "snapshot-create"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let dataset = param_str(params, "dataset")?;
        let name = param_str(params, "name")?;
        if !valid_name(name) || name.starts_with("auto-") {
            return Err(Refusal(
                "request-invalid",
                "snapshot names are lowercase letters, digits, - and _, not auto-".into(),
            ));
        }
        let durable = self.state.durable();
        known_dataset(&durable, dataset)?;
        if list_snapshots(&durable, dataset)
            .iter()
            .any(|(n, _)| n == name)
        {
            return Err(Refusal("name-taken", name.into()));
        }
        Ok(json!({ "dataset": dataset, "name": name, "takes": "snapshot" }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let dataset = param_str(&plan, "dataset")?.to_owned();
                let name = param_str(&plan, "name")?.to_owned();
                if !valid_name(&name) || name.starts_with("auto-") {
                    return Err(Refusal("plan-invalid", name));
                }
                let kind = known_dataset(&state.durable(), &dataset)?;
                create_snapshot(kind, &dataset, &name)?;
                super::shadow::sync(&state)?;
                Ok(json!({ "dataset": dataset, "snapshot": name }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn sized(
    dataset: &str,
    name: &str,
    created_at: i64,
    referenced_bytes: Option<u64>,
) -> SnapshotSize {
    SnapshotSize {
        snapshot: Snapshot {
            dataset: dataset.into(),
            name: name.into(),
            created_at,
            automatic: parse_auto(name).is_some(),
        },
        referenced_bytes,
    }
}

fn zfs_row(line: &str) -> Option<SnapshotSize> {
    let mut fields = line.split('\t');
    let (dataset, name) = fields.next()?.split_once('@')?;
    if super::replication_dataset(dataset) {
        return None;
    }
    let created = fields.next()?;
    let at = parse_auto(name).map_or_else(|| created.parse().unwrap_or(0), |(_, t)| t);
    Some(sized(dataset, name, at, fields.next()?.parse().ok()))
}

fn referenced_groups(rows: &str) -> std::collections::HashMap<&str, u64> {
    rows.lines()
        .filter_map(|row| {
            let mut columns = row.split_whitespace();
            Some((
                columns.next()?.strip_prefix("0/")?,
                columns.next()?.parse().ok()?,
            ))
        })
        .collect()
}

/// Lists all managed datasets with one inventory per matching pool.
pub fn list(state: &StateFiles, dataset: Option<&str>) -> Vec<SnapshotSize> {
    let mut out = vec![];
    for pool in state.durable().pools {
        if dataset.is_some_and(|d| d.split_once('/').map(|x| x.0) != Some(pool.name.as_str())) {
            continue;
        }
        match pool.kind {
            PoolKind::Zfs => {
                let rows = try_run(
                    "zfs",
                    &[
                        "list",
                        "-H",
                        "-p",
                        "-r",
                        "-t",
                        "snapshot",
                        "-o",
                        "name,creation,referenced",
                        &pool.name,
                    ],
                )
                .unwrap_or_default();
                out.extend(rows.lines().filter_map(zfs_row).filter(|row| {
                    let d = &row.snapshot.dataset;
                    d.contains('/') && dataset.is_none_or(|selected| selected == d)
                }));
            }
            PoolKind::Btrfs => {
                let rows = btrfs_rows(&pool.name);
                let groups = try_run(
                    "btrfs",
                    &[
                        "qgroup",
                        "show",
                        "--raw",
                        &format!("{POOL_ROOT}/{}", pool.name),
                    ],
                )
                .unwrap_or_default();
                let sizes = referenced_groups(&groups);
                let datasets: std::collections::HashSet<_> = pool.datasets.into_iter().collect();
                for line in rows.lines() {
                    let Some((_, path)) = line.split_once(" path .snapshots/") else {
                        continue;
                    };
                    let Some((folder, _)) = path.split_once('/') else {
                        continue;
                    };
                    let d = format!("{}/{folder}", pool.name);
                    if !datasets.contains(&d) || dataset.is_some_and(|selected| selected != d) {
                        continue;
                    }
                    if let Some((name, at)) = btrfs_entry(line, folder) {
                        let bytes = line
                            .split_whitespace()
                            .nth(1)
                            .and_then(|id| sizes.get(id))
                            .copied();
                        out.push(sized(&d, &name, at, bytes));
                    }
                }
            }
            PoolKind::Array => {}
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.snapshot.created_at));
    out
}

#[test]
fn local_inventory_excludes_receivers_and_restore_staging() {
    let rows = [
        "tank/.enzimos-replica-a/history@copy\t1\t100",
        "tank/.enzimos-restore-b@copy\t2\t200",
        "tank/.enzimos-dest-c/child@copy\t3\t300",
        "tank/photos/history@copy\t4\t400",
    ];
    let local: Vec<_> = rows.into_iter().filter_map(zfs_row).collect();
    assert_eq!(local, [sized("tank/photos/history", "copy", 4, Some(400))]);
}

#[test]
fn inventories_report_referenced_bytes_without_counting_parent_groups() {
    let row = zfs_row("pool/home@copy\t123\t8192").unwrap();
    assert_eq!(
        json!(row),
        json!({"dataset":"pool/home","name":"copy","createdAt":123,"automatic":false,"referencedBytes":8192})
    );
    let groups = referenced_groups("qgroupid rfer excl\n0/42 4096 100\n1/42 999 33");
    assert_eq!(groups.get("42"), Some(&4096));
    assert_eq!(groups.get("43"), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Tuesday, 22:30 UTC, in the middle of a month.
    const T: i64 = 1_797_373_800;
    const HOUR: i64 = 3600;
    const DAY: i64 = 86_400;

    #[test]
    fn names_round_trip_and_calendar() {
        assert_eq!(auto_name(Kind::Daily, T), "auto-daily-20261215T223000Z");
        assert_eq!(
            parse_auto("auto-daily-20261215T223000Z"),
            Some((Kind::Daily, T))
        );
        assert_eq!(parse_auto("manual-1"), None);
        assert_eq!(parse_auto("auto-daily-20261315T223000Z"), None);
        assert_eq!(parse_auto("auto-yearly-20261215T223000Z"), None);
        for t in [0, 951_782_400, T, 4_102_444_800] {
            assert_eq!(
                parse_auto(&auto_name(Kind::Hourly, t)),
                Some((Kind::Hourly, t))
            );
        }
        assert_eq!(
            auto_name(Kind::Hourly, Kind::Weekly.period_start(T, &TimeZone::UTC)),
            "auto-hourly-20261214T000000Z"
        );
        assert_eq!(
            auto_name(Kind::Hourly, Kind::Monthly.period_start(T, &TimeZone::UTC)),
            "auto-hourly-20261201T000000Z"
        );
        assert_eq!(
            auto_name(Kind::Hourly, Kind::Daily.period_start(T, &TimeZone::UTC)),
            "auto-hourly-20261215T000000Z"
        );
        assert_eq!(Kind::Hourly.period_start(T, &TimeZone::UTC), T - 30 * 60);
        // Leap day and year boundaries.
        assert_eq!(
            auto_name(Kind::Daily, 951_782_400),
            "auto-daily-20000229T000000Z"
        );
        assert_eq!(
            auto_name(
                Kind::Hourly,
                Kind::Monthly.period_start(4_102_444_800 - 1, &TimeZone::UTC)
            ),
            "auto-hourly-20991201T000000Z"
        );
    }

    /// Runs the schedule every 15 minutes for `span` seconds from `T`,
    /// applying each plan, and returns the surviving snapshots.
    fn simulate(policy: SnapshotPolicy, span: i64, mut existing: Vec<String>) -> Vec<String> {
        let mut now = T;
        while now <= T + span {
            let plan = plan_tick(now, &TimeZone::UTC, &policy, &existing);
            existing.retain(|n| !plan.destroy.contains(n));
            existing.extend(plan.create);
            now += 15 * 60;
        }
        existing
    }

    fn count(names: &[String], kind: &str) -> usize {
        names
            .iter()
            .filter(|n| n.starts_with(&format!("auto-{kind}-")))
            .count()
    }

    #[test]
    fn retention_over_time() {
        let policy = SnapshotPolicy {
            hourly: 24,
            daily: 7,
            weekly: 4,
            monthly: 3,
        };
        let after_a_day = simulate(policy, DAY, vec![]);
        assert_eq!(count(&after_a_day, "hourly"), 24);
        assert_eq!(count(&after_a_day, "daily"), 2);
        let after_100_days = simulate(
            policy,
            100 * DAY,
            vec!["before-adoption".into(), "manual".into()],
        );
        assert_eq!(count(&after_100_days, "hourly"), 24);
        assert_eq!(count(&after_100_days, "daily"), 7);
        assert_eq!(count(&after_100_days, "weekly"), 4);
        assert_eq!(count(&after_100_days, "monthly"), 3);
        // Snapshots the schedule did not take are never removed.
        assert!(after_100_days.contains(&"before-adoption".to_owned()));
        assert!(after_100_days.contains(&"manual".to_owned()));
        // The newest hourly is from the last hour simulated.
        let newest = after_100_days
            .iter()
            .filter_map(|n| parse_auto(n))
            .filter(|(k, _)| *k == Kind::Hourly)
            .map(|(_, t)| t)
            .max()
            .unwrap();
        assert!(T + 100 * DAY - newest < HOUR);
    }

    #[test]
    fn one_snapshot_per_period_and_turning_a_kind_off() {
        let policy = SnapshotPolicy {
            daily: 3,
            ..SnapshotPolicy::default()
        };
        let first = plan_tick(T, &TimeZone::UTC, &policy, &[]);
        assert_eq!(first.create, ["auto-daily-20261215T223000Z"]);
        // Later the same day: nothing new.
        let again = plan_tick(T + HOUR, &TimeZone::UTC, &policy, &first.create);
        assert_eq!(again, TickPlan::default());
        // Daily turned off: its snapshots go, hourly ones are not affected.
        let existing = vec![
            "auto-daily-20261215T223000Z".to_owned(),
            "auto-hourly-20261215T223000Z".to_owned(),
        ];
        let off = plan_tick(
            T + HOUR,
            &TimeZone::UTC,
            &SnapshotPolicy {
                hourly: 5,
                ..SnapshotPolicy::default()
            },
            &existing,
        );
        assert_eq!(off.destroy, ["auto-daily-20261215T223000Z"]);
        assert_eq!(off.create, ["auto-hourly-20261215T233000Z"]);
    }

    #[test]
    fn a_clock_set_back_does_not_wipe_snapshots() {
        let policy = SnapshotPolicy {
            daily: 2,
            ..SnapshotPolicy::default()
        };
        let existing: Vec<String> = (0..2)
            .map(|d| auto_name(Kind::Daily, T + d * DAY))
            .collect();
        // The clock jumps back a year: one new snapshot, and only the oldest
        // beyond the count of two goes.
        let plan = plan_tick(T - 365 * DAY, &TimeZone::UTC, &policy, &existing);
        assert_eq!(plan.create.len(), 1);
        assert_eq!(plan.destroy, [auto_name(Kind::Daily, T)]);
    }

    #[tokio::test]
    async fn one_schedule_is_set_on_several_folders_together() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateFiles::new(dir.path().join("storage.json"), dir.path().join("run.json"));
        state
            .update_durable(|s| {
                s.pools = serde_json::from_value(json!([{
                    "name": "tank", "kind": "btrfs", "layout": "single", "disks": [],
                    "datasets": ["tank/docs", "tank/photos"],
                }]))
                .unwrap();
                Ok(())
            })
            .unwrap();
        let set = PolicySet {
            state: state.clone(),
        };
        let policy = |daily| json!({"hourly": 0, "daily": daily, "weekly": 0, "monthly": 0});
        let one = set
            .plan(&json!({"dataset": "tank/docs", "policy": policy(30)}))
            .unwrap();
        set.run(one, std::sync::Arc::new(|_| {})).await.unwrap();

        let params = |folders: &[&str]| json!({"datasets": folders, "policy": policy(7)});
        assert!(set.plan(&params(&[])).is_err());
        assert!(set.plan(&params(&["tank/docs", "tank/gone"])).is_err());
        let all = set.plan(&params(&["tank/docs", "tank/photos"])).unwrap();
        assert_eq!(all["previous"], json!({"tank/docs": policy(30)}));
        set.run(all, std::sync::Arc::new(|_| {})).await.unwrap();
        let policies = state.durable().snapshot_policies;
        assert_eq!(policies.len(), 2);
        assert!(policies.values().all(|p| p.daily == 7));
    }

    /// Runs the schedule every 10 minutes from `from` to `to` in `zone` and
    /// returns the automatic snapshots taken (nothing is removed: the counts
    /// are large).
    fn run_in(
        zone: &str,
        from: &str,
        to: &str,
        policy: SnapshotPolicy,
    ) -> (TimeZone, Vec<(Kind, i64)>) {
        let tz = jiff::tz::db().get(zone).unwrap();
        let start = from
            .parse::<jiff::civil::DateTime>()
            .unwrap()
            .to_zoned(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        let end = to
            .parse::<jiff::civil::DateTime>()
            .unwrap()
            .to_zoned(tz.clone())
            .unwrap()
            .timestamp()
            .as_second();
        let mut existing: Vec<String> = Vec::new();
        let mut now = start;
        while now < end {
            let plan = plan_tick(now, &tz, &policy, &existing);
            assert!(plan.destroy.is_empty());
            existing.extend(plan.create);
            now += 600;
        }
        (tz, existing.iter().filter_map(|n| parse_auto(n)).collect())
    }

    fn local_days(tz: &TimeZone, taken: &[(Kind, i64)], kind: Kind) -> Vec<String> {
        taken
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, t)| {
                Timestamp::from_second(*t)
                    .unwrap()
                    .to_zoned(tz.clone())
                    .date()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn one_daily_snapshot_per_local_day_across_daylight_saving_changes() {
        let policy = SnapshotPolicy {
            hourly: 1000,
            daily: 1000,
            weekly: 0,
            monthly: 0,
        };
        // Autumn: 1 November 2026 has 25 hours in New York.
        let (tz, taken) = run_in(
            "America/New_York",
            "2026-10-31T00:00",
            "2026-11-03T00:00",
            policy,
        );
        assert_eq!(
            local_days(&tz, &taken, Kind::Daily),
            ["2026-10-31", "2026-11-01", "2026-11-02"]
        );
        let hourly =
            |taken: &[(Kind, i64)]| taken.iter().filter(|(k, _)| *k == Kind::Hourly).count();
        assert_eq!(
            hourly(&taken),
            24 + 25 + 24,
            "the repeated hour is its own hour"
        );
        // Spring: 8 March 2026 has 23 hours.
        let (tz, taken) = run_in(
            "America/New_York",
            "2026-03-07T00:00",
            "2026-03-10T00:00",
            policy,
        );
        assert_eq!(
            local_days(&tz, &taken, Kind::Daily),
            ["2026-03-07", "2026-03-08", "2026-03-09"]
        );
        assert_eq!(hourly(&taken), 24 + 23 + 24);
        // Daily snapshots are taken at local midnight, not UTC midnight.
        let first = taken.iter().find(|(k, _)| *k == Kind::Daily).unwrap().1;
        let local = Timestamp::from_second(first).unwrap().to_zoned(tz.clone());
        assert_eq!((local.hour(), local.minute()), (0, 0));
    }

    #[test]
    fn a_day_without_a_midnight_still_gets_one_snapshot() {
        // Santiago moves its clocks forward at midnight: 6 September 2026
        // starts at 01:00.
        let policy = SnapshotPolicy {
            hourly: 0,
            daily: 1000,
            weekly: 1000,
            monthly: 1000,
        };
        let (tz, taken) = run_in(
            "America/Santiago",
            "2026-09-04T00:00",
            "2026-09-08T00:00",
            policy,
        );
        assert_eq!(
            local_days(&tz, &taken, Kind::Daily),
            ["2026-09-04", "2026-09-05", "2026-09-06", "2026-09-07"]
        );
        // A new ISO week starts on Monday 7 September; the month on the 1st.
        assert_eq!(
            local_days(&tz, &taken, Kind::Weekly),
            ["2026-09-04", "2026-09-07"]
        );
        assert_eq!(local_days(&tz, &taken, Kind::Monthly), ["2026-09-04"]);
    }

    #[test]
    fn names_stay_unique_in_the_repeated_hour() {
        let policy = SnapshotPolicy {
            hourly: 1000,
            ..SnapshotPolicy::default()
        };
        let (_, taken) = run_in(
            "Europe/Dublin",
            "2026-10-25T00:00",
            "2026-10-25T04:00",
            policy,
        );
        let mut times: Vec<i64> = taken.iter().map(|(_, t)| *t).collect();
        times.dedup();
        assert_eq!(times.len(), taken.len());
        // 00:00 to 04:00 local spans five real hours on that day.
        assert_eq!(taken.len(), 5);
    }
}

#[test]
fn previous_versions_use_the_subvolume_time_and_exact_dataset() {
    let time = Timestamp::from_second(123456)
        .unwrap()
        .strftime("%Y-%m-%d %H:%M:%S");
    let row = format!("ID 3 gen 5 cgen 4 top level 5 otime {time} path .snapshots/docs/earlier");
    assert_eq!(btrfs_entry(&row, "docs"), Some(("earlier".into(), 123456)));
    assert!(btrfs_entry(&row, "doc").is_none());
    assert!(btrfs_entry(&format!("{row}/nested"), "docs").is_none());
}
