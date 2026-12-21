//! Read-only queries: system facts the API needs but cannot read itself,
//! such as SMART data, which needs raw disk access. Queries change nothing.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use enzimos_server_protocol::{Disk, DiskHealth};
use serde_json::Value;

use crate::operation::Refusal;

/// One kind of read-only query.
pub trait Query: Send + Sync {
    fn name(&self) -> &'static str;
    fn run(&self, params: &Value) -> Result<Value, Refusal>;
}

/// The queries a service answers.
#[derive(Default, Clone)]
pub struct Queries {
    queries: BTreeMap<&'static str, Arc<dyn Query>>,
}

impl Queries {
    pub fn with(mut self, query: impl Query + 'static) -> Self {
        self.queries.insert(query.name(), Arc::new(query));
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Query>> {
        self.queries.get(name).cloned()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.queries.keys().copied().collect()
    }
}

/// `disks`: every physical disk with its SMART health.
pub struct Disks;

impl Query for Disks {
    fn name(&self) -> &'static str {
        "disks"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let output = Command::new("lsblk")
            .args([
                "--json",
                "--bytes",
                "--nodeps",
                "--output",
                "NAME,TYPE,MODEL,SERIAL,WWN,SIZE,ROTA,TRAN",
            ])
            .output()
            .map_err(|e| Refusal("lsblk-failed", e.to_string()))?;
        if !output.status.success() {
            return Err(Refusal(
                "lsblk-failed",
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        let listing: Value = serde_json::from_slice(&output.stdout)
            .map_err(|e| Refusal("lsblk-failed", e.to_string()))?;
        let mut disks = Vec::new();
        for device in listing["blockdevices"].as_array().into_iter().flatten() {
            if device["type"] != "disk" {
                continue;
            }
            let name = device["name"].as_str().unwrap_or_default();
            // Loop, RAM, optical, and ZFS zvol devices are not physical drives.
            if is_virtual_block_device(name) {
                continue;
            }
            // smartctl's exit status is a bit mask of findings; its JSON is
            // what matters, so the status is not treated as failure.
            let smart = smart_report(name, device["rota"].as_bool().unwrap_or(false));
            disks.push(disk(device, &smart));
        }
        serde_json::to_value(disks).map_err(|e| Refusal("internal", e.to_string()))
    }
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

/// Marks a report kept from before the disk spun down.
const ASLEEP: &str = "enzimosAsleep";

static REPORTS: std::sync::Mutex<std::collections::BTreeMap<String, Value>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `smartctl --json --all` for a kernel disk name. A spinning disk that is
/// spun down is left asleep: its last report stands in, marked asleep, so
/// watching the dashboard never wakes disks.
pub fn smart_report(name: &str, rotational: bool) -> Value {
    const SKIPPED: i32 = 9;
    let path = format!("/dev/{name}");
    let mut command = Command::new("smartctl");
    command.args(["--json=c", "--all"]);
    if rotational {
        command.args(["-n", "standby,9"]);
    }
    let Ok(out) = command.arg(&path).output() else {
        return Value::Null;
    };
    let mut reports = REPORTS.lock().expect("smart report lock");
    // smartctl's exit status is a bit mask of findings; its JSON is what
    // matters, so the status is not treated as failure, except for the
    // status that says it skipped a sleeping disk.
    if rotational && out.status.code() == Some(SKIPPED) {
        let mut kept = reports
            .get(name)
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()));
        kept[ASLEEP] = Value::Bool(true);
        return kept;
    }
    let report = serde_json::from_slice::<Value>(&out.stdout).unwrap_or(Value::Null);
    if report.is_object() {
        reports.insert(name.to_owned(), report.clone());
    }
    report
}

fn enclosure_slot(device: &std::path::Path) -> Option<u32> {
    let mut slot = None;
    for entry in std::fs::read_dir(device).ok()? {
        let entry = entry.ok()?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"enclosure_device:")
        {
            if slot.is_some() {
                return None;
            }
            slot = Some(
                std::fs::read_to_string(entry.path().join("slot"))
                    .ok()?
                    .trim()
                    .parse()
                    .ok()?,
            );
        }
    }
    slot
}

/// One disk from its `lsblk` entry and `smartctl --json` output.
pub fn disk(device: &Value, smart: &Value) -> Disk {
    let name = text(&device["name"]);
    let serial = Some(text(&device["serial"]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text(&smart["serial_number"]));
    let wwn = text(&device["wwn"]);
    let model = Some(text(&device["model"]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text(&smart["model_name"]));
    let id = if !wwn.is_empty() {
        format!("wwn-{wwn}")
    } else if !serial.is_empty() {
        format!("serial-{serial}")
    } else {
        format!("name-{name}")
    };
    let (health, health_notes) = health(smart);
    Disk {
        id,
        slot: enclosure_slot(std::path::Path::new(&format!(
            "/sys/class/block/{name}/device"
        ))),
        name,
        model,
        serial,
        size_bytes: device["size"].as_u64().unwrap_or(0),
        rotational: device["rota"].as_bool().unwrap_or(false),
        transport: text(&device["tran"]),
        health,
        health_notes,
        temperature_celsius: smart["temperature"]["current"].as_i64(),
        power_on_hours: smart["power_on_time"]["hours"].as_u64(),
        asleep: smart[ASLEEP] == true,
    }
}

/// The health verdict and the reasons for anything other than `good`.
pub fn health(smart: &Value) -> (DiskHealth, Vec<String>) {
    let Some(passed) = smart["smart_status"]["passed"].as_bool() else {
        return (DiskHealth::Unknown, vec!["no SMART data".into()]);
    };
    let mut notes = Vec::new();
    if !passed {
        notes.push("SMART reports the disk is failing".into());
    }
    let attribute = |id: u64| {
        smart["ata_smart_attributes"]["table"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["id"].as_u64() == Some(id))
            .and_then(|a| a["raw"]["value"].as_u64())
            .unwrap_or(0)
    };
    for (id, what) in [
        (5, "bad sectors replaced"),
        (197, "unstable sectors"),
        (198, "unreadable sectors"),
    ] {
        let count = attribute(id);
        if count > 0 {
            notes.push(format!("{count} {what}"));
        }
    }
    // The newest self-test is first in the log.
    let last_test = &smart["ata_smart_self_test_log"]["standard"]["table"][0]["status"]["passed"];
    let last_nvme_test = &smart["nvme_self_test_log"]["table"][0]["self_test_result"]["value"];
    if last_test.as_bool() == Some(false)
        || last_nvme_test
            .as_u64()
            .is_some_and(|r| (4..=7).contains(&r))
    {
        notes.push("the last SMART self-test failed".into());
    }
    let nvme = &smart["nvme_smart_health_information_log"];
    let critical = nvme["critical_warning"].as_u64().unwrap_or(0);
    if critical != 0 {
        notes.push(format!("NVMe critical warning 0x{critical:02x}"));
    }
    if let Some(used) = nvme["percentage_used"].as_u64().filter(|u| *u >= 90) {
        notes.push(format!("{used} % of rated endurance used"));
    }
    if let Some(errors) = nvme["media_errors"].as_u64().filter(|e| *e > 0) {
        notes.push(format!("{errors} media errors"));
    }
    let health = if !passed || critical != 0 {
        DiskHealth::Failing
    } else if notes.is_empty() {
        DiskHealth::Good
    } else {
        DiskHealth::Attention
    };
    (health, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_unique_enclosure_slot_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path();
        assert_eq!(super::enclosure_slot(device), None);
        let link = device.join("enclosure_device:7");
        std::fs::create_dir(&link).unwrap();
        std::fs::write(link.join("slot"), "-1").unwrap();
        assert_eq!(super::enclosure_slot(device), None);
        std::fs::write(link.join("slot"), "0\n").unwrap();
        assert_eq!(super::enclosure_slot(device), Some(0));
        std::fs::create_dir(device.join("enclosure_device:8")).unwrap();
        assert_eq!(super::enclosure_slot(device), None);
    }

    fn sata(reallocated: u64, passed: bool) -> Value {
        json!({
            "model_name": "WDC WD40EFRX-68N32N0",
            "serial_number": "WD-WCC7K1234567",
            "smart_status": {"passed": passed},
            "temperature": {"current": 34},
            "power_on_time": {"hours": 31502},
            "ata_smart_attributes": {"table": [
                {"id": 5, "name": "Reallocated_Sector_Ct", "raw": {"value": reallocated}},
                {"id": 197, "name": "Current_Pending_Sector", "raw": {"value": 0}},
                {"id": 9, "name": "Power_On_Hours", "raw": {"value": 31502}}
            ]}
        })
    }

    fn device(name: &str) -> Value {
        json!({"name": name, "type": "disk", "model": "WDC WD40EFRX-68N32N0", "serial": "WD-WCC7K1234567",
               "wwn": "0x50014ee2b5a1b2c3", "size": 4000787030016u64, "rota": true, "tran": "sata"})
    }

    #[test]
    fn healthy_sata_disk() {
        let d = disk(&device("sda"), &sata(0, true));
        assert_eq!((d.health, d.health_notes.len()), (DiskHealth::Good, 0));
        assert_eq!(d.id, "wwn-0x50014ee2b5a1b2c3");
        assert_eq!(
            (d.temperature_celsius, d.power_on_hours),
            (Some(34), Some(31502))
        );
        assert!(d.rotational);
    }

    #[test]
    fn reallocated_sectors_need_attention_and_failed_smart_is_failing() {
        let d = disk(&device("sda"), &sata(12, true));
        assert_eq!(
            (d.health, d.health_notes.clone()),
            (
                DiskHealth::Attention,
                vec!["12 bad sectors replaced".to_owned()]
            )
        );
        assert_eq!(
            disk(&device("sda"), &sata(0, false)).health,
            DiskHealth::Failing
        );
    }

    #[test]
    fn nvme_wear_and_warnings() {
        let nvme = |used: u64, critical: u64| {
            json!({"smart_status": {"passed": true}, "temperature": {"current": 41},
                   "nvme_smart_health_information_log": {"percentage_used": used, "critical_warning": critical, "media_errors": 0}})
        };
        let dev = json!({"name": "nvme0n1", "type": "disk", "model": "Samsung SSD 980", "serial": "S64", "wwn": null,
                         "size": 1000204886016u64, "rota": false, "tran": "nvme"});
        assert_eq!(disk(&dev, &nvme(3, 0)).health, DiskHealth::Good);
        assert_eq!(disk(&dev, &nvme(92, 0)).health, DiskHealth::Attention);
        assert_eq!(disk(&dev, &nvme(3, 4)).health, DiskHealth::Failing);
        assert_eq!(disk(&dev, &nvme(3, 0)).id, "serial-S64");
    }

    #[test]
    fn usb_enclosure_without_smart_is_unknown() {
        let dev = json!({"name": "sdb", "type": "disk", "model": null, "serial": null, "wwn": null,
                         "size": 64023257088u64, "rota": false, "tran": "usb"});
        let d = disk(&dev, &Value::Null);
        assert_eq!((d.health, d.id.as_str()), (DiskHealth::Unknown, "name-sdb"));
    }
}

pub(crate) fn is_virtual_block_device(name: &str) -> bool {
    ["loop", "zram", "sr", "ram", "zd"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod virtual_disk_filter_tests {
    use super::is_virtual_block_device;

    #[test]
    fn excludes_zvols_and_virtual_devices_but_keeps_physical_drives() {
        assert!(is_virtual_block_device("zd0"));
        assert!(is_virtual_block_device("zd16"));
        assert!(is_virtual_block_device("loop0"));
        assert!(is_virtual_block_device("zram0"));
        assert!(is_virtual_block_device("sr0"));
        assert!(!is_virtual_block_device("sda"));
        assert!(!is_virtual_block_device("vda"));
        assert!(!is_virtual_block_device("nvme0n1"));
    }
}
