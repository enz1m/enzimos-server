//! Restarting and shutting the server down, and reading its logs.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::apps::Apps;
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;
use crate::storage::param_str;

// CHANGE is released before the delayed reboot sends SIGTERM.
pub(crate) static POWER_TIMER: PowerTimer = PowerTimer(AtomicBool::new(false));

pub(crate) struct PowerTimer(AtomicBool);

impl PowerTimer {
    pub(crate) fn submitted(&self, accepted: bool) -> bool {
        if accepted {
            self.0.store(true, Ordering::Release);
        }
        accepted
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[test]
fn only_an_accepted_power_timer_stops_waiting_replacements() {
    let timer = PowerTimer(AtomicBool::new(false));
    assert!(!timer.submitted(false));
    assert!(!timer.pending());
    assert!(timer.submitted(true));
    assert!(timer.pending());
    assert!(!timer.submitted(false));
    assert!(timer.pending());
}

/// `system-power`: `{action: restart | shutdown}`. Apps and shares stop
/// cleanly; apps start again by themselves after a restart.
pub struct SystemPower(pub Apps);

impl Provider for SystemPower {
    fn name(&self) -> &'static str {
        "system-power"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let action = param_str(params, "action")?;
        if action != "restart" && action != "shutdown" {
            return Err(Refusal(
                "request-invalid",
                "action is restart or shutdown".into(),
            ));
        }
        let apps = self.0.kept_running();
        let vms = running_vm_names();
        Ok(json!({
            "action": action,
            "power": action,
            "apps": apps,
            "vms": vms,
            "stepIds": [format!("power-{action}")],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            let action = param_str(&plan, "action")?;
            let verb = match action {
                "restart" => "reboot",
                "shutdown" => "poweroff",
                _ => return Err(Refusal("plan-invalid", action.to_owned())),
            };
            progress(&format!("power-{action}"));
            // A few seconds later, so the outcome reaches the dashboard.
            let started = Command::new("systemd-run")
                .args([
                    "--on-active=5",
                    "--unit=enzimos-server-power",
                    "systemctl",
                    verb,
                ])
                .output()
                .map_err(|e| Refusal("command-failed", e.to_string()))?;
            if !POWER_TIMER.submitted(started.status.success()) {
                return Err(Refusal(
                    "command-failed",
                    String::from_utf8_lossy(&started.stderr).trim().to_owned(),
                ));
            }
            Ok(json!({ "power": action }))
        })
    }
}

fn journal_args(source: &str) -> Option<Vec<&'static str>> {
    let units: &[&str] = match source {
        "server" => &[
            "enzimos-server-api.service",
            "enzimos-server-system.service",
            "enzimos-server-console.service",
            "enzimos-server-boot-check.service",
        ],
        "shares" => &["smb.service", "nfs-server.service", "avahi-daemon.service"],
        "storage" => &[
            "zfs-zed.service",
            "zfs-import-cache.service",
            "zfs-mount.service",
            "smartd.service",
        ],
        "apps" => &["docker.service", "enzimos-server-ai.service"],
        "vms" => &["libvirtd.service", "virtqemud.service"],
        "network" => &[
            "NetworkManager.service",
            "wsdd.service",
            "tailscaled.service",
        ],
        "updates" => &[
            "enzimos-server-update-recover.service",
            "enzimos-server-update-restart.service",
        ],
        "problems" => return Some(vec!["-b", "-p", "warning"]),
        _ => return None,
    };
    Some(units.iter().flat_map(|u| ["-u", *u]).collect())
}

/// `logs`: `{source, lines}`. The newest lines of one part of the server.
pub struct LogsQuery;

impl Query for LogsQuery {
    fn name(&self) -> &'static str {
        "logs"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let source = param_str(params, "source")?;
        let args = journal_args(source)
            .ok_or_else(|| Refusal("request-invalid", format!("no log source {source}")))?;
        let lines = params["lines"]
            .as_u64()
            .unwrap_or(300)
            .clamp(10, 5000)
            .to_string();
        let mut command = Command::new("journalctl");
        command
            .args(["--no-pager", "--reverse", "-o", "short-iso", "-n", &lines])
            .args(args);
        // `boot`, `hour`, `day` or `week`; the whole journal otherwise.
        match params["since"].as_str().unwrap_or("") {
            "boot" => {
                command.arg("-b");
            }
            "hour" => {
                command.args(["--since", "-1h"]);
            }
            "day" => {
                command.args(["--since", "-1d"]);
            }
            "week" => {
                command.args(["--since", "-7d"]);
            }
            "" | "all" => {}
            other => return Err(Refusal("request-invalid", format!("since {other}"))),
        }
        // Plain words, matched without regard to case.
        if let Some(search) = params["search"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if search.len() > 100 {
                return Err(Refusal("request-invalid", "a shorter search".into()));
            }
            let literal: String = search
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == ' ' {
                        c.to_string()
                    } else {
                        format!("\\{c}")
                    }
                })
                .collect();
            command.args(["--case-sensitive=false", "-g", &literal]);
        }
        let out = command
            .output()
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
        let clean = crate::diagnostics::redact_secrets(&String::from_utf8_lossy(&out.stdout));
        Ok(json!({ "logs": clean }))
    }
}

fn parse_running_vms(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn running_vm_names() -> Vec<String> {
    let Ok(out) = Command::new("timeout")
        .args(["5s", "virsh"])
        .args(["-c", "qemu:///system", "list", "--name", "--state-running"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_running_vms(&String::from_utf8_lossy(&out.stdout))
}
