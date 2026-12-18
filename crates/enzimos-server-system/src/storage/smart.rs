//! SMART: each disk's attribute table and self-test log, self-tests on a
//! schedule or on request, and the temperature limits the dashboard warns
//! at. A disk runs its self-test by itself; its result appears in the log,
//! and a failed one makes the disk's health "needs attention".

use std::process::Command;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::state::{SmartSettings, StateFiles};
use super::{inventory, param_str};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;

const HOUR: i64 = 60 * 60;
/// How soon a scheduled test that didn't start is tried again.
const RETRY: i64 = 6 * HOUR;

/// The smartctl report for a kernel disk name.
fn report(name: &str) -> Value {
    Command::new("smartctl")
        .args(["--json=c", "-x", &format!("/dev/{name}")])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(Value::Null)
}

fn kernel_name(state: &StateFiles, id: &str) -> Result<(String, bool), Refusal> {
    inventory::gather(&state.durable())?
        .into_iter()
        .find(|d| d.disk.id == id)
        .map(|d| (d.disk.name, d.disk.rotational))
        .ok_or_else(|| Refusal("disk-not-found", id.into()))
}

/// The attribute table, self-test log and running test, from a report.
pub fn details(smart: &Value) -> Value {
    let attributes: Vec<Value> = smart["ata_smart_attributes"]["table"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            json!({
                "id": a["id"], "name": a["name"].as_str().unwrap_or("").replace('_', " "),
                "value": a["value"], "worst": a["worst"], "threshold": a["thresh"],
                "raw": a["raw"]["string"].as_str().unwrap_or(""),
                "failing": a["when_failed"].as_str().is_some_and(|w| !w.is_empty()),
            })
        })
        .collect();
    let nvme: Vec<Value> = smart["nvme_smart_health_information_log"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.is_number())
        .map(|(k, v)| json!({ "name": k.replace('_', " "), "raw": v.to_string() }))
        .collect();
    // Disks that keep only the extended log (larger or newer drives) list
    // their tests there.
    let log = &smart["ata_smart_self_test_log"];
    let ata_tests = log["standard"]["table"]
        .as_array()
        .filter(|t| !t.is_empty())
        .or_else(|| log["extended"]["table"].as_array())
        .cloned()
        .unwrap_or_default();
    let nvme_tests = smart["nvme_self_test_log"]["table"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let tests: Vec<Value> = ata_tests
        .iter()
        .map(|t| json!({ "kind": t["type"]["string"], "result": t["status"]["string"], "passed": t["status"]["passed"], "hours": t["lifetime_hours"] }))
        .chain(nvme_tests.iter().map(|t| {
            let code = t["self_test_result"]["value"].as_u64().unwrap_or(15);
            json!({ "kind": t["self_test_code"]["string"], "result": t["self_test_result"]["string"], "passed": code == 0, "hours": t["power_on_hours"] })
        }))
        .take(20)
        .collect();
    let running = smart["ata_smart_data"]["self_test"]["status"]["remaining_percent"]
        .as_u64()
        .or_else(|| {
            smart["nvme_self_test_log"]["current_self_test_completion_percent"]
                .as_u64()
                .map(|done| 100 - done.min(100))
        });
    json!({
        "available": smart["smart_status"]["passed"].is_boolean(),
        "attributes": if attributes.is_empty() { nvme } else { attributes },
        "tests": tests,
        "testRemainingPercent": running,
        "temperature": smart["temperature"]["current"],
        "powerOnHours": smart["power_on_time"]["hours"],
        "shortMinutes": smart["ata_smart_data"]["self_test"]["polling_minutes"]["short"],
        "longMinutes": smart["ata_smart_data"]["self_test"]["polling_minutes"]["extended"],
        "canTest": smart["ata_smart_data"]["capabilities"]["self_tests_supported"].as_bool().unwrap_or(false)
            || smart["nvme_controller_capabilities"]["self_test"].as_bool().unwrap_or(false),
    })
}

/// `smart`: `{disk}`. The disk's SMART details.
pub struct DetailsQuery {
    pub state: StateFiles,
}

impl Query for DetailsQuery {
    fn name(&self) -> &'static str {
        "smart"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let (name, _) = kernel_name(&self.state, param_str(params, "disk")?)?;
        Ok(details(&report(&name)))
    }
}

/// `smart-settings`: the schedules and temperature limits.
pub struct SettingsQuery {
    pub state: StateFiles,
}

impl Query for SettingsQuery {
    fn name(&self) -> &'static str {
        "smart-settings"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        Ok(serde_json::to_value(self.state.durable().smart).expect("json"))
    }
}

pub(crate) fn parse_settings(params: &Value) -> Result<SmartSettings, Refusal> {
    let settings: SmartSettings = serde_json::from_value(params.clone())
        .map_err(|e| Refusal("request-invalid", e.to_string()))?;
    let schedule_ok = |s: &str| ["daily", "weekly", "monthly", "off"].contains(&s);
    if !schedule_ok(&settings.short) || !schedule_ok(&settings.long) {
        return Err(Refusal(
            "request-invalid",
            "schedules are daily, weekly, monthly or off".into(),
        ));
    }
    let pair_ok = |w: u8, c: u8| (25..=90).contains(&w) && w < c && c <= 95;
    if !pair_ok(settings.hdd_warning, settings.hdd_critical)
        || !pair_ok(settings.ssd_warning, settings.ssd_critical)
    {
        return Err(Refusal(
            "request-invalid",
            "a warning from 25 °C, below its critical limit, which is at most 95 °C".into(),
        ));
    }
    Ok(settings)
}

/// `smart-settings-set`: `{short, long, hddWarning, hddCritical, ssdWarning, ssdCritical}`.
pub struct SettingsSet {
    pub state: StateFiles,
}

impl Provider for SettingsSet {
    fn name(&self) -> &'static str {
        "smart-settings-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        Ok(serde_json::to_value(parse_settings(params)?).expect("json"))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            let settings = parse_settings(&plan)?;
            state.update_durable(|s| {
                s.smart = settings.clone();
                Ok(())
            })?;
            Ok(json!({ "saved": true }))
        })
    }
}

/// Whether the self-test log gained a long test since `before`: its pass or
/// fail, or `None` when no new long test is there (the test was skipped,
/// aborted or is older than the burn-in).
pub fn new_long_test(before: &[Value], after: &[Value]) -> Option<bool> {
    let key = |t: &Value| {
        (
            t["kind"].to_string(),
            t["hours"].to_string(),
            t["result"].to_string(),
        )
    };
    let mut old: Vec<_> = before.iter().map(key).collect();
    for t in after {
        if let Some(i) = old.iter().position(|k| *k == key(t)) {
            old.remove(i);
            continue;
        }
        let kind = t["kind"].as_str().unwrap_or_default().to_ascii_lowercase();
        if kind.contains("extended") || kind.contains("long") {
            return Some(t["passed"].as_bool() == Some(true));
        }
    }
    None
}

pub fn start_test(name: &str, kind: &str) -> Result<(), Refusal> {
    let out = Command::new("smartctl")
        .args(["-t", kind])
        .arg(if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/dev/{name}")
        })
        .output()
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    // smartctl's exit status is a bit mask, and some disks accept the
    // command without starting anything: only its own words count.
    let text = String::from_utf8_lossy(&out.stdout);
    let begun = text.contains("Testing has begun")
        || text.contains("Self-test has begun")
        || text.contains("self-test has begun");
    let code = out.status.code().unwrap_or(-1);
    if code < 0 || code & 0b111 != 0 || !begun {
        let reason = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("smartctl failed")
            .trim()
            .to_owned();
        return Err(start_refusal(code, &text, &reason));
    }
    Ok(())
}

/// Why a self-test didn't start: the disk can't run one (it says so), or
/// something failed this time (the device didn't open, a command failed),
/// which says nothing about the disk.
fn start_refusal(code: i32, text: &str, reason: &str) -> Refusal {
    let lower = text.to_ascii_lowercase();
    let unsupported = code >= 0
        && code & 0b011 == 0
        && (lower.contains("not supported")
            || lower.contains("unavailable")
            || lower.contains("does not support")
            || lower.contains("doesn't support"));
    if unsupported {
        Refusal(
            "smart-unsupported",
            format!("this disk can't run a self-test ({reason})"),
        )
    } else {
        Refusal(
            "command-failed",
            format!("the self-test didn't start ({reason})"),
        )
    }
}

/// `smart-test`: `{disk, kind: short | long}`. Starts a self-test now.
pub struct TestNow {
    pub state: StateFiles,
}

impl Provider for TestNow {
    fn name(&self) -> &'static str {
        "smart-test"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let kind = param_str(params, "kind")?;
        if kind != "short" && kind != "long" {
            return Err(Refusal("request-invalid", "kind is short or long".into()));
        }
        let id = param_str(params, "disk")?;
        let disk = inventory::gather(&self.state.durable())?
            .into_iter()
            .find(|d| d.disk.id == id)
            .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
        if details(&report(&disk.disk.name))["canTest"] != true {
            return Err(Refusal(
                "smart-unsupported",
                format!("{} can't run self-tests", disk.disk.model),
            ));
        }
        Ok(
            json!({ "disk": id, "kind": kind, "smartTest": kind, "model": disk.disk.model, "serial": disk.disk.serial, "stepIds": ["smart-test"] }),
        )
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "disk")?;
                let kind = param_str(&plan, "kind")?;
                let (name, _) = kernel_name(&state, id)?;
                progress("smart-test");
                start_test(&name, kind)?;
                Ok(json!({ "started": kind }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// When the schedule last looked at the disks.
static LAST_LOOK: Mutex<i64> = Mutex::new(0);

/// Starts the scheduled self-tests that are due, at most once an hour. A
/// disk runs one test at a time; the long test wins when both are due.
pub fn tick(state: &StateFiles, now: i64) {
    {
        let mut last = LAST_LOOK.lock().expect("smart lock");
        if now - *last < HOUR {
            return;
        }
        *last = now;
    }
    // State that can't be read schedules nothing and is never rewritten.
    let durable = match state.durable_checked() {
        Ok(durable) => durable,
        Err(e) => {
            tracing::error!(error = %e.1, "storage state can't be read; no SMART tests are scheduled");
            return;
        }
    };
    let settings = durable.smart.clone();
    let Ok(disks) = inventory::gather(&durable) else {
        return;
    };
    let mut started = Vec::new();
    for disk in disks
        .iter()
        .filter(|d| d.disk.health != enzimos_server_protocol::DiskHealth::Unknown)
    {
        for (kind, schedule) in [("long", &settings.long), ("short", &settings.short)] {
            let Some(every) = super::health::interval(schedule) else {
                continue;
            };
            let key = format!("{}/{kind}", disk.disk.id);
            match durable.smart_tests.get(&key) {
                // First seen: the first test is one interval from now.
                None => {
                    started.push((key, now));
                    break;
                }
                Some(last) if now - last >= every => {
                    if start_test(
                        &disk.disk.name,
                        if kind == "long" { "long" } else { "short" },
                    )
                    .is_ok()
                    {
                        tracing::info!(disk = %disk.disk.name, kind, "scheduled SMART test started");
                        started.push((key, now));
                    } else {
                        // Tried again in six hours, not a whole interval later.
                        tracing::warn!(disk = %disk.disk.name, kind, "scheduled SMART test didn't start");
                        started.push((key, now - every + RETRY.min(every)));
                    }
                    break;
                }
                Some(_) => {}
            }
        }
    }
    if !started.is_empty() {
        let _ = state.update_durable(|s| {
            for (key, at) in &started {
                s.smart_tests.insert(key.clone(), *at);
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_leaves_unreadable_state_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage.json");
        std::fs::write(&path, b"{ \"pools\": [ broken").unwrap();
        let state = StateFiles::new(&path, dir.path().join("runtime.json"));
        *LAST_LOOK.lock().unwrap() = 0;
        tick(&state, 10 * HOUR);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ \"pools\": [ broken");
    }

    #[test]
    fn a_failed_start_isnt_taken_for_an_unsupported_disk() {
        // The disk says it can't.
        assert_eq!(
            start_refusal(4, "SMART Self-test not supported", "x").0,
            "smart-unsupported"
        );
        // The device didn't open, or nothing says why: not the disk's answer.
        assert_eq!(
            start_refusal(
                2,
                "Smartctl open device: /dev/sdb failed: No such device",
                "x"
            )
            .0,
            "command-failed"
        );
        assert_eq!(
            start_refusal(4, "SMART command failed", "x").0,
            "command-failed"
        );
        assert_eq!(start_refusal(-1, "", "x").0, "command-failed");
    }

    #[test]
    fn the_report_becomes_a_table_and_a_log() {
        let smart = json!({
            "smart_status": {"passed": true},
            "temperature": {"current": 38},
            "ata_smart_data": {"self_test": {"status": {"remaining_percent": 60}, "polling_minutes": {"short": 2, "extended": 540}}, "capabilities": {"self_tests_supported": true}},
            "ata_smart_attributes": {"table": [
                {"id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "worst": 100, "thresh": 10, "when_failed": "", "raw": {"value": 12, "string": "12"}},
                {"id": 194, "name": "Temperature_Celsius", "value": 62, "worst": 40, "thresh": 0, "when_failed": "", "raw": {"string": "38 (Min/Max 20/45)"}}
            ]},
            "ata_smart_self_test_log": {"standard": {"table": [
                {"type": {"string": "Extended offline"}, "status": {"string": "Completed: read failure", "passed": false}, "lifetime_hours": 31000}
            ]}}
        });
        let d = details(&smart);
        assert_eq!(d["attributes"][0]["name"], "Reallocated Sector Ct");
        assert_eq!(d["attributes"][1]["raw"], "38 (Min/Max 20/45)");
        assert_eq!(d["tests"][0]["passed"], false);
        assert_eq!(
            (
                d["testRemainingPercent"].as_u64(),
                d["longMinutes"].as_u64(),
                d["canTest"].as_bool()
            ),
            (Some(60), Some(540), Some(true))
        );
        let (health, notes) = crate::query::health(&smart);
        assert_eq!(health, enzimos_server_protocol::DiskHealth::Attention);
        assert!(notes.iter().any(|n| n.contains("self-test failed")));
    }

    #[test]
    fn settings_are_checked() {
        let ok = json!({"short": "weekly", "long": "monthly", "hddWarning": 45, "hddCritical": 55, "ssdWarning": 60, "ssdCritical": 70});
        assert!(parse_settings(&ok).is_ok());
        let mut bad = ok.clone();
        bad["hddWarning"] = json!(60);
        assert!(parse_settings(&bad).is_err());
        let mut bad = ok;
        bad["short"] = json!("hourly");
        assert!(parse_settings(&bad).is_err());
    }

    #[test]
    fn only_a_new_long_test_counts() {
        let t = |kind: &str, hours: u64, passed: bool| json!({"kind": kind, "hours": hours, "result": if passed { "ok" } else { "bad" }, "passed": passed});
        let before = vec![
            t("Extended offline", 100, true),
            t("Short offline", 120, true),
        ];
        // An old successful long test is not this burn-in's.
        assert_eq!(new_long_test(&before, &before), None);
        let mut after = vec![t("Extended offline", 150, true)];
        after.extend(before.clone());
        assert_eq!(new_long_test(&before, &after), Some(true));
        let mut failed = vec![t("Extended offline", 150, false)];
        failed.extend(before.clone());
        assert_eq!(new_long_test(&before, &failed), Some(false));
        // A new short test only: the long one didn't run.
        let mut short = vec![t("Short offline", 151, true)];
        short.extend(before.clone());
        assert_eq!(new_long_test(&before, &short), None);
    }

    #[test]
    fn the_extended_log_is_read_when_the_standard_one_is_empty() {
        let smart = json!({"ata_smart_self_test_log": {"standard": {"table": []}, "extended": {"table": [
            {"type": {"string": "Extended offline"}, "status": {"string": "Completed without error", "passed": true}, "lifetime_hours": 7}
        ]}}});
        assert_eq!(details(&smart)["tests"][0]["hours"], 7);
    }
}
