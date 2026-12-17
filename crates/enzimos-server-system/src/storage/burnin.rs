//! Burn-in: testing an empty disk before it holds anything. `badblocks`
//! writes and reads back four patterns over the whole disk (or only reads it,
//! for a quicker check), then the disk runs its long SMART self-test. The
//! counters that show a disk wearing out (reallocated, pending and
//! unreadable sectors, cable errors) are compared before and after.
//!
//! A burn-in takes hours or days, so it runs in its own transient systemd
//! unit, not as an operation: the operation only starts it. Its progress and
//! result are in a state file the dashboard reads.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use enzimos_server_protocol::DiskRole;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::state::StateFiles;
use super::{inventory, param_str, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;

const DIR: &str = "/var/lib/enzimos-server-system/burn-in";
/// A pessimistic speed for estimates, bytes per second.
const SPEED: u64 = 150 * 1024 * 1024;

/// The counters that show a disk wearing out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub reallocated: u64,
    pub pending: u64,
    pub uncorrectable: u64,
    pub crc_errors: u64,
    pub media_errors: u64,
}

impl Counters {
    pub fn read(smart: &Value) -> Self {
        let raw = |id: u64| {
            smart["ata_smart_attributes"]["table"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|a| a["id"].as_u64() == Some(id))
                .and_then(|a| a["raw"]["value"].as_u64())
                .unwrap_or(0)
        };
        Self {
            reallocated: raw(5),
            pending: raw(197),
            uncorrectable: raw(198),
            crc_errors: raw(199),
            media_errors: smart["nvme_smart_health_information_log"]["media_errors"]
                .as_u64()
                .unwrap_or(0),
        }
    }

    /// Whether any counter went up from `before`.
    pub fn worse_than(&self, before: &Counters) -> bool {
        self.reallocated > before.reallocated
            || self.pending > before.pending
            || self.uncorrectable > before.uncorrectable
            || self.crc_errors > before.crc_errors
            || self.media_errors > before.media_errors
    }
}

/// A burn-in's state file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BurnIn {
    pub disk: String,
    pub device: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    /// `write` (destructive, four patterns) or `read`.
    pub mode: String,
    pub started: i64,
    /// `badblocks`, `smart`, `done`.
    pub phase: String,
    /// Of the whole burn-in, 0 to 100.
    pub percent: u8,
    pub bad_blocks: u64,
    pub before: Counters,
    pub after: Option<Counters>,
    /// The long self-test's result, or `unavailable`.
    pub smart_test: Option<String>,
    pub finished: Option<i64>,
    /// `passed`, `failed` or `stopped`.
    pub result: Option<String>,
    pub detail: String,
}

fn file(disk: &str) -> PathBuf {
    Path::new(DIR).join(format!("{}.json", disk.replace('/', "_")))
}

fn unit(device: &str) -> String {
    let name = device.rsplit('/').next().unwrap_or(device);
    format!("enzimos-server-burn-in-{name}")
}

pub fn read(disk: &str) -> Option<BurnIn> {
    serde_json::from_slice(&std::fs::read(file(disk)).ok()?).ok()
}

fn write(b: &BurnIn) {
    let _ = std::fs::create_dir_all(DIR);
    let path = file(&b.disk);
    let temporary = path.with_extension("tmp");
    if std::fs::write(&temporary, serde_json::to_vec_pretty(b).expect("json")).is_ok() {
        let _ = std::fs::rename(&temporary, &path);
    }
}

pub fn all() -> Vec<BurnIn> {
    let mut out: Vec<BurnIn> = std::fs::read_dir(DIR)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.started));
    out
}

/// Whether a burn-in is writing to or reading this disk now.
pub fn running(disk: &str) -> bool {
    read(disk).is_some_and(|b| {
        b.finished.is_none()
            && try_run("systemctl", &["is-active", "--quiet", &unit(&b.device)]).is_some()
    })
}

/// Estimated seconds: `badblocks` passes at a modest speed, then the long
/// self-test.
pub fn estimate(size: u64, mode: &str, long_minutes: u64) -> u64 {
    let passes = if mode == "write" { 8 } else { 1 };
    size / SPEED * passes + long_minutes * 60
}

/// `disk-burn-in`: `{disk, mode: write | read}`.
pub struct Start {
    pub state: StateFiles,
}

impl Provider for Start {
    fn name(&self) -> &'static str {
        "disk-burn-in"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "disk")?;
        let mode = param_str(params, "mode")?;
        if mode != "write" && mode != "read" {
            return Err(Refusal("request-invalid", "mode is write or read".into()));
        }
        if running(id) {
            return Err(Refusal(
                "operation-running",
                "this disk's burn-in is still running".into(),
            ));
        }
        let disks = inventory::gather(&self.state.durable())?;
        let disk = disks
            .iter()
            .find(|d| d.disk.id == id)
            .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
        if disk.role != DiskRole::Empty || disk.by_id.is_empty() {
            return Err(Refusal(
                "disk-not-empty",
                format!("{} is not an empty disk", disk.disk.model),
            ));
        }
        let smart = super::smart::details(&report(&disk.disk.name));
        let long = smart["longMinutes"].as_u64().unwrap_or(0);
        Ok(json!({
            "disk": id,
            "mode": mode,
            "byId": disk.by_id,
            "disks": [{ "id": id, "byId": disk.by_id, "model": disk.disk.model, "serial": disk.disk.serial, "sizeBytes": disk.disk.size_bytes }],
            "estimateSeconds": estimate(disk.disk.size_bytes, mode, long),
            "smartTest": smart["canTest"],
            "erases": if mode == "write" { Value::String("Everything on this disk is overwritten.".into()) } else { Value::Null },
            "burnIn": mode,
            "stepIds": ["burn-in-start"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "disk")?.to_owned();
                let mode = param_str(&plan, "mode")?.to_owned();
                let by_id = param_str(&plan, "byId")?.to_owned();
                let disks = inventory::gather(&state.durable())?;
                let disk = disks
                    .iter()
                    .find(|d| d.disk.id == id && d.by_id == by_id && d.role == DiskRole::Empty)
                    .ok_or_else(|| {
                        Refusal(
                            "plan-stale",
                            "the disk is no longer the empty disk you chose".into(),
                        )
                    })?;
                progress("burn-in-start");
                let me = std::env::current_exe().map_err(|e| Refusal("internal", e.to_string()))?;
                let b = BurnIn {
                    disk: id.clone(),
                    device: by_id.clone(),
                    model: disk.disk.model.clone(),
                    serial: disk.disk.serial.clone(),
                    size_bytes: disk.disk.size_bytes,
                    mode: mode.clone(),
                    started: super::now(),
                    phase: "badblocks".into(),
                    before: Counters::read(&report(&disk.disk.name)),
                    ..BurnIn::default()
                };
                write(&b);
                let out = Command::new("systemd-run")
                    .args([
                        "--unit",
                        &unit(&by_id),
                        "--collect",
                        "--description",
                        "enzimOS Server disk burn-in",
                    ])
                    .arg(me)
                    .args(["--burn-in", &id, &by_id, &mode])
                    .output()
                    .map_err(|e| Refusal("command-failed", e.to_string()))?;
                if !out.status.success() {
                    return Err(Refusal(
                        "command-failed",
                        String::from_utf8_lossy(&out.stderr).trim().to_owned(),
                    ));
                }
                Ok(json!({ "started": id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `disk-burn-in-stop`: `{disk}`.
pub struct Stop;

impl Provider for Stop {
    fn name(&self) -> &'static str {
        "disk-burn-in-stop"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "disk")?;
        let b = read(id)
            .filter(|b| b.finished.is_none())
            .ok_or_else(|| Refusal("not-found", "no burn-in is running on this disk".into()))?;
        Ok(json!({ "disk": id, "model": b.model, "serial": b.serial, "stepIds": ["burn-in-stop"] }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            let id = param_str(&plan, "disk")?.to_owned();
            let mut b = read(&id).ok_or_else(|| Refusal("not-found", id.clone()))?;
            progress("burn-in-stop");
            let _ = try_run("systemctl", &["stop", &unit(&b.device)]);
            if b.finished.is_none() {
                b.finished = Some(super::now());
                b.result = Some("stopped".into());
                b.detail = "Stopped before the end; the disk was not fully tested.".into();
                write(&b);
            }
            Ok(json!({ "stopped": id }))
        })
    }
}

/// `burn-ins`: every burn-in's state, newest first.
pub struct List;

impl Query for List {
    fn name(&self) -> &'static str {
        "burn-ins"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let mut out = all();
        // A unit that died without writing its end (a power cut) is over.
        for b in out.iter_mut().filter(|b| b.finished.is_none()) {
            if try_run("systemctl", &["is-active", "--quiet", &unit(&b.device)]).is_none()
                && super::now() - b.started > 120
            {
                b.finished = Some(super::now());
                b.result = Some("stopped".into());
                b.detail =
                    "It stopped before the end, for example because the server restarted.".into();
                write(b);
            }
        }
        Ok(serde_json::to_value(out).expect("json"))
    }
}

fn report(name_or_path: &str) -> Value {
    let device = if name_or_path.starts_with('/') {
        name_or_path.to_owned()
    } else {
        format!("/dev/{name_or_path}")
    };
    Command::new("smartctl")
        .args(["--json=c", "-x", &device])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(Value::Null)
}

/// Overall percent from what `badblocks` reported: `stage` of `stages`, at
/// `percent` of the stage. `badblocks` is 90 % of the burn-in.
fn overall(stage: u32, stages: u32, percent: f64) -> u8 {
    let done = (f64::from(stage.saturating_sub(1)) + percent / 100.0) / f64::from(stages.max(1));
    (done.clamp(0.0, 1.0) * 90.0) as u8
}

/// The newest "NN.NN% done" in `badblocks` progress output, and whether a
/// new stage began since `seen` bytes.
fn parse_progress(text: &str) -> Option<f64> {
    let at = text.rfind("% done")?;
    let start = text[..at].rfind(|c: char| !(c.is_ascii_digit() || c == '.'))? + 1;
    text[start..at].parse().ok()
}

/// The burn-in itself, run by the transient unit:
/// `enzimos-server-system --burn-in ID DEVICE MODE`.
pub fn run_cli(id: &str, device: &str, mode: &str) -> i32 {
    let Some(mut b) = read(id) else {
        eprintln!("no burn-in state for {id}");
        return 1;
    };
    let stages: u32 = if mode == "write" { 8 } else { 1 };
    let mut args = vec!["-b", "4096", "-s", "-v"];
    if mode == "write" {
        args.push("-w");
    }
    args.push(device);
    let child = Command::new("badblocks")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        b.finished = Some(super::now());
        b.result = Some("failed".into());
        b.detail = "badblocks could not start".into();
        write(&b);
        return 1;
    };
    // Bad block numbers come on stdout, one per line.
    let mut stdout = child.stdout.take().expect("piped");
    let counter = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text.lines()
            .filter(|l| l.trim().parse::<u64>().is_ok())
            .count() as u64
    });
    let mut stderr = child.stderr.take().expect("piped");
    let mut buffer = [0u8; 4096];
    let mut tail = String::new();
    let mut stage = 0u32;
    let mut last_write = std::time::Instant::now();
    while let Ok(n) = stderr.read(&mut buffer) {
        if n == 0 {
            break;
        }
        tail.push_str(&String::from_utf8_lossy(&buffer[..n]));
        let cut = tail.rfind(['\r', '\n', '\u{8}']).map_or(0, |i| i + 1);
        let current = tail[..cut].to_owned();
        tail = tail[cut..].to_owned();
        // Each pattern's write and its read-back are stages.
        stage += (current.matches("Testing with pattern").count()
            + current.matches("Reading and comparing").count()
            + current.matches("Checking blocks").count()) as u32;
        if let Some(percent) = parse_progress(&current) {
            b.percent = overall(stage, stages, percent);
        }
        if last_write.elapsed() > Duration::from_secs(5) {
            write(&b);
            last_write = std::time::Instant::now();
        }
    }
    let status = child.wait();
    b.bad_blocks = counter.join().unwrap_or(0);
    if !status.as_ref().is_ok_and(|s| s.success()) {
        b.finished = Some(super::now());
        b.result = Some("failed".into());
        b.detail = format!(
            "badblocks stopped with an error after finding {} bad blocks",
            b.bad_blocks
        );
        b.after = Some(Counters::read(&report(device)));
        write(&b);
        return 1;
    }
    b.percent = 90;
    b.phase = "smart".into();
    write(&b);
    let smart = super::smart::details(&report(device));
    if smart["canTest"].as_bool() == Some(true)
        && Command::new("smartctl")
            .args(["-t", "long", device])
            .output()
            .is_ok_and(|o| o.status.code().is_some_and(|c| c & 0b11 == 0))
    {
        std::thread::sleep(Duration::from_secs(60));
        loop {
            let now = super::smart::details(&report(device));
            match now["testRemainingPercent"].as_u64() {
                Some(remaining) if remaining > 0 => {
                    b.percent = 90 + ((100 - remaining.min(100)) / 10) as u8;
                    write(&b);
                    std::thread::sleep(Duration::from_secs(60));
                }
                _ => {
                    let last = &now["tests"][0];
                    b.smart_test = Some(if last["passed"].as_bool() == Some(true) {
                        "passed".into()
                    } else {
                        last["result"].as_str().unwrap_or("failed").to_owned()
                    });
                    break;
                }
            }
        }
    } else {
        b.smart_test = Some("unavailable".into());
    }
    let after = Counters::read(&report(device));
    let worse = after.worse_than(&b.before);
    let test_failed = b
        .smart_test
        .as_deref()
        .is_some_and(|t| t != "passed" && t != "unavailable");
    b.after = Some(after);
    b.percent = 100;
    b.phase = "done".into();
    b.finished = Some(super::now());
    let passed = b.bad_blocks == 0 && !worse && !test_failed;
    b.result = Some(if passed { "passed" } else { "failed" }.into());
    b.detail = if passed {
        "No bad blocks, no worn sectors, and the disk's own test passed.".into()
    } else {
        let mut reasons = Vec::new();
        if b.bad_blocks > 0 {
            reasons.push(format!("{} bad blocks", b.bad_blocks));
        }
        if worse {
            reasons.push("worn-sector counters went up".into());
        }
        if test_failed {
            reasons.push("its SMART self-test failed".into());
        }
        format!("Don't trust this disk with data: {}.", reasons.join(", "))
    };
    write(&b);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_estimates() {
        assert_eq!(
            parse_progress("Testing with pattern 0xaa:  12.34% done, 0:10 elapsed. (0/0/0 errors)"),
            Some(12.34)
        );
        assert_eq!(parse_progress("\u{8}\u{8} 99.90% done, 1:00"), Some(99.9));
        assert_eq!(parse_progress("Checking for bad blocks"), None);
        assert_eq!(overall(1, 8, 50.0), 5);
        assert_eq!(overall(8, 8, 100.0), 90);
        assert_eq!(overall(1, 1, 50.0), 45);
        let four_tb = 4_000_000_000_000u64;
        assert!(estimate(four_tb, "write", 480) > estimate(four_tb, "read", 480));
    }

    #[test]
    fn worn_sector_counters_are_compared() {
        let before = Counters {
            reallocated: 2,
            ..Counters::default()
        };
        assert!(!before.worse_than(&before));
        assert!(
            Counters {
                pending: 1,
                ..before
            }
            .worse_than(&before)
        );
        let smart = json!({"ata_smart_attributes": {"table": [{"id": 5, "raw": {"value": 3}}, {"id": 199, "raw": {"value": 7}}]}});
        assert_eq!(
            Counters::read(&smart),
            Counters {
                reallocated: 3,
                crc_errors: 7,
                ..Counters::default()
            }
        );
    }
}
