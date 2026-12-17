//! What the power button does, and spinning disks that spin down when idle.
//!
//! The button is logind's `HandlePowerKey`, set in a drop-in. Spin-down is
//! each disk's standby timer (`hdparm -S`), which disks forget when they
//! lose power, so it is set again at start, after changes, and for disks
//! that appear later.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;
use crate::storage::inventory;
use crate::storage::state::{PowerSettings, StateFiles};

const BUTTONS: &[&str] = &["poweroff", "reboot", "ignore"];
/// The spin-down choices, in minutes; `hdparm -S` can express each.
pub const MINUTES: &[u32] = &[0, 10, 15, 20, 30, 60, 120, 180, 240, 300];
const LOGIND_DROP_IN: &str = "/etc/systemd/logind.conf.d/50-enzimos-server-power-key.conf";

/// The `hdparm -S` value for a standby timer: 5-second steps up to 20
/// minutes, then 30-minute steps.
pub fn standby_value(minutes: u32) -> u32 {
    match minutes {
        0 => 0,
        m if m <= 20 => m * 12,
        m => 240 + m / 30,
    }
}

pub fn logind_drop_in(button: &str) -> String {
    format!(
        "# Written by enzimOS Server: what the power button does.\n[Login]\nHandlePowerKey={button}\nHandlePowerKeyLongPress=poweroff\n"
    )
}

fn parse(params: &Value) -> Result<PowerSettings, Refusal> {
    let bad = |what: &str| Refusal("request-invalid", what.into());
    let button = params["button"].as_str().unwrap_or("poweroff");
    if !BUTTONS.contains(&button) {
        return Err(bad("the button does poweroff, reboot or ignore"));
    }
    let minutes = |v: &Value| {
        v.as_u64()
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| MINUTES.contains(m))
            .ok_or_else(|| bad("spin-down minutes are one of the offered choices"))
    };
    let spin_down_minutes = minutes(&params["spinDownMinutes"])?;
    let mut disks = BTreeMap::new();
    if let Some(map) = params["disks"].as_object() {
        for (id, m) in map {
            if id.is_empty() || id.len() > 128 {
                return Err(bad("not a disk id"));
            }
            disks.insert(id.clone(), minutes(m)?);
        }
    }
    Ok(PowerSettings {
        button: button.to_owned(),
        spin_down_minutes,
        disks,
    })
}

/// Sets the power button's action.
pub fn apply_button(button: &str) -> Result<(), Refusal> {
    let failed = |e: std::io::Error| Refusal("command-failed", e.to_string());
    std::fs::create_dir_all("/etc/systemd/logind.conf.d").map_err(failed)?;
    let text = logind_drop_in(button);
    if std::fs::read_to_string(LOGIND_DROP_IN).ok().as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    let temporary = format!("{LOGIND_DROP_IN}.new");
    std::fs::write(&temporary, text).map_err(failed)?;
    std::fs::rename(&temporary, LOGIND_DROP_IN).map_err(failed)?;
    // logind rereads its configuration on SIGHUP; sessions are untouched.
    crate::storage::run(
        "command-failed",
        "systemctl",
        &["kill", "--signal=SIGHUP", "systemd-logind.service"],
    )?;
    Ok(())
}

/// The standby timer each disk got, by disk id, and whether it took.
static APPLIED: Mutex<BTreeMap<String, (u32, bool)>> = Mutex::new(BTreeMap::new());

fn effective(settings: &PowerSettings, id: &str) -> u32 {
    settings
        .disks
        .get(id)
        .copied()
        .unwrap_or(settings.spin_down_minutes)
}

/// Sets the standby timer on spinning disks that don't have the wanted one
/// yet (every disk with `all`). Flash disks have no spindle to stop.
pub fn apply_spin_down(state: &StateFiles, all: bool) {
    let durable = state.durable();
    let Ok(disks) = inventory::gather(&durable) else {
        return;
    };
    let mut applied = APPLIED.lock().expect("spin-down lock");
    for disk in disks.iter().filter(|d| d.disk.rotational) {
        let minutes = effective(&durable.power, &disk.disk.id);
        if !all
            && applied
                .get(&disk.disk.id)
                .is_some_and(|(m, _)| *m == minutes)
        {
            continue;
        }
        let ok = Command::new("hdparm")
            .args(["-S", &standby_value(minutes).to_string()])
            .arg(format!("/dev/{}", disk.disk.name))
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            tracing::warn!(disk = %disk.disk.name, "the disk refused a standby timer");
        }
        applied.insert(disk.disk.id.clone(), (minutes, ok));
    }
}

/// `power-settings-set`: `{button, spinDownMinutes, disks: {id: minutes}}`.
pub struct SettingsSet {
    pub state: StateFiles,
}

impl Provider for SettingsSet {
    fn name(&self) -> &'static str {
        "power-settings-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        Ok(serde_json::to_value(parse(params)?).expect("json"))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let settings = parse(&plan)?;
                apply_button(&settings.button)?;
                state.update_durable(|s| {
                    s.power = settings.clone();
                    Ok(())
                })?;
                apply_spin_down(&state, true);
                Ok(json!({ "saved": true }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `power-settings`: the settings, the choices, and each spinning disk with
/// its timer and whether it sleeps now.
pub struct SettingsQuery {
    pub state: StateFiles,
}

impl Query for SettingsQuery {
    fn name(&self) -> &'static str {
        "power-settings"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let durable = self.state.durable();
        let applied = APPLIED.lock().expect("spin-down lock").clone();
        let disks: Vec<Value> = inventory::gather(&durable)?
            .iter()
            .filter(|d| d.disk.rotational)
            .map(|d| {
                json!({
                    "id": d.disk.id,
                    "name": d.disk.name,
                    "model": d.disk.model,
                    "sizeBytes": d.disk.size_bytes,
                    "pool": match &d.role {
                        enzimos_server_protocol::DiskRole::Pool { pool } => Some(pool.as_str()),
                        _ => None,
                    },
                    "minutes": effective(&durable.power, &d.disk.id),
                    "own": durable.power.disks.contains_key(&d.disk.id),
                    "asleep": d.disk.asleep,
                    "refused": applied.get(&d.disk.id).is_some_and(|(_, ok)| !ok),
                })
            })
            .collect();
        Ok(json!({
            "settings": durable.power,
            "minutes": MINUTES,
            "buttons": BUTTONS,
            "disks": disks,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_values_follow_hdparm() {
        assert_eq!(standby_value(0), 0);
        assert_eq!(standby_value(10), 120);
        assert_eq!(standby_value(20), 240);
        assert_eq!(standby_value(30), 241);
        assert_eq!(standby_value(60), 242);
        assert_eq!(standby_value(300), 250);
        assert!(MINUTES.iter().all(|m| standby_value(*m) <= 251));
    }

    #[test]
    fn settings_are_checked() {
        let s = parse(&json!({"button": "ignore", "spinDownMinutes": 30, "disks": {"wwn-1": 0}}))
            .unwrap();
        assert_eq!((s.button.as_str(), s.spin_down_minutes), ("ignore", 30));
        assert_eq!(effective(&s, "wwn-1"), 0);
        assert_eq!(effective(&s, "wwn-2"), 30);
        assert!(parse(&json!({"button": "suspend", "spinDownMinutes": 0})).is_err());
        assert!(parse(&json!({"button": "poweroff", "spinDownMinutes": 7})).is_err());
        assert!(logind_drop_in("ignore").contains("HandlePowerKey=ignore\n"));
    }
}
