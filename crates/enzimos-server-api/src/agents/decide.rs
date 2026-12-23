//! What agents may change. Every change to the server is in this table, and
//! the finished plan decides, not the tool that asked for it. The switch for
//! agents, their connections, limits and rooms are no such changes: only
//! people reach those, in the dashboard.

use enzimos_server_protocol::AgentLevel::{self, Everyday, Manage};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Run,
    /// A person has to agree first.
    Ask,
    Never,
}

enum Rule {
    /// Runs when the check knows everything in the plan, and asks otherwise.
    /// The check gets what was asked for and the plan.
    RunsIf(AgentLevel, fn(&Value, &Value) -> bool),
    Asks(AgentLevel),
    Never,
}
use Rule::{Asks, Never, RunsIf};

const RULES: &[(&str, Rule)] = &[
    ("app-control", RunsIf(Everyday, app_control)),
    ("vm-power", RunsIf(Everyday, vm_power)),
    ("app-configure", RunsIf(Everyday, app_configure)),
    ("app-update", Asks(Everyday)),
    ("app-update-policy", Asks(Everyday)),
    ("vm-update", RunsIf(Everyday, vm_update)),
    ("snapshot-create", Asks(Everyday)),
    ("vm-snapshot", Asks(Everyday)),
    ("app-install", Asks(Manage)),
    ("app-remove", Asks(Manage)),
    ("vm-delete", Asks(Manage)),
    ("vm-snapshot-delete", Asks(Manage)),
    ("share-set", Asks(Manage)),
    ("share-remove", Asks(Manage)),
    ("snapshot-policy-set", Asks(Manage)),
    ("pool-check-run", Asks(Manage)),
    ("smart-pool-scrub", Asks(Manage)),
    ("system-power", Asks(Manage)),
    ("system-update", Asks(Manage)),
    ("network-change", Asks(Manage)),
    ("app-move", Never),
    ("app-restore-retry", Never),
    ("apps-web-ports", Never),
    ("array-parity", Never),
    ("backups-setup", Never),
    ("dataset-change", Never),
    ("dataset-create", Never),
    ("disk-burn-in", Never),
    ("disk-burn-in-stop", Never),
    ("disk-erase", Never),
    ("disk-replace", Never),
    ("import-adopt", Never),
    ("import-readonly", Never),
    ("import-release", Never),
    ("pool-add", Never),
    ("pool-attach", Never),
    ("pool-check-set", Never),
    ("pool-create", Never),
    ("pool-destroy", Never),
    ("pool-remove-device", Never),
    ("power-settings-set", Never),
    ("share-group-remove", Never),
    ("share-group-set", Never),
    ("smart-cache-attach", Never),
    ("smart-cache-detach", Never),
    ("smart-cache-replace", Never),
    ("smart-fast-discard", Never),
    ("smart-fast-mirror-folder-create", Never),
    ("smart-fast-mirror-replace", Never),
    ("smart-folder-accept-conversion", Never),
    ("smart-folder-create", Never),
    ("smart-folder-delete", Never),
    ("smart-folder-device-change", Never),
    ("smart-folder-preset-set", Never),
    ("smart-folder-purge-deleted", Never),
    ("smart-folder-restore-deleted", Never),
    ("smart-folder-restore-retained", Never),
    ("smart-folder-share", Never),
    ("smart-folder-snapshot", Never),
    ("smart-parity-evacuate", Never),
    ("smart-parity-expand", Never),
    ("smart-parity-folder-create", Never),
    ("smart-parity-set-create", Never),
    ("smart-parity-set-maintenance", Never),
    ("smart-parity-set-reshape", Never),
    ("smart-parity-set-scrub", Never),
    ("smart-pool-adjudicate", Never),
    ("smart-pool-area-create", Never),
    ("smart-pool-audit", Never),
    ("smart-pool-calibrate-disks", Never),
    ("smart-pool-create", Never),
    ("smart-pool-destroy", Never),
    ("smart-pool-disk-add", Never),
    ("smart-pool-disk-rejoin", Never),
    ("smart-pool-disk-remove", Never),
    ("smart-pool-disk-replace", Never),
    ("smart-pool-grow", Never),
    ("smart-pool-import", Never),
    ("smart-pool-job-control", Never),
    ("smart-pool-reassign-owners", Never),
    ("smart-pool-schedule-set", Never),
    ("smart-settings-set", Never),
    ("smart-test", Never),
    ("smart-unsafe-folder-create", Never),
    ("smb-options", Never),
    ("system-rollback", Never),
    ("update-source", Never),
    ("vm-backup", Never),
    ("vm-backup-delete", Never),
    ("vm-backup-restore", Never),
    ("vm-boot-options", Never),
    ("vm-clone", Never),
    ("vm-create", Never),
    ("vm-import", Never),
    ("vm-library-setup", Never),
    ("vm-media-delete", Never),
    ("vm-snapshot-rollback", Never),
    ("vm-usb-attach", Never),
    ("vm-usb-detach", Never),
    ("vpn-peer-remove", Never),
    ("vpn-set", Never),
];

pub(super) fn decide(level: AgentLevel, operation: &str, params: &Value, plan: &Value) -> Decision {
    match RULES.iter().find(|(name, _)| *name == operation) {
        Some((_, RunsIf(needs, known))) if level >= *needs => {
            if known(params, plan) {
                Decision::Run
            } else {
                Decision::Ask
            }
        }
        Some((_, Asks(needs))) if level >= *needs => Decision::Ask,
        _ => Decision::Never,
    }
}

fn app_control(params: &Value, plan: &Value) -> bool {
    matches!(
        params["action"].as_str(),
        Some("start" | "stop" | "restart")
    ) && plan["name"].is_string()
        && *plan == json!({"id": params["id"], "name": plan["name"], "action": params["action"]})
}

/// Cutting the power loses what the guest hasn't saved, so it asks.
fn vm_power(params: &Value, plan: &Value) -> bool {
    matches!(
        params["action"].as_str(),
        Some("start" | "shutdown" | "reboot" | "pause" | "resume")
    ) && plan["vm"]["uuid"].is_string()
        && *plan
            == json!({
                "vm": {
                    "name": params["name"],
                    "action": params["action"],
                    "uuid": plan["vm"]["uuid"],
                },
                "warnings": [],
            })
}

/// Only the memory and processor limits differ from what the app has now.
fn app_configure(params: &Value, plan: &Value) -> bool {
    let lan = &params["lanAddress"];
    let lan = if *lan == "" { &Value::Null } else { lan };
    let limits = |change: &Value| matches!(change["field"].as_str(), Some("memoryMb" | "cpus"));
    plan["name"].is_string()
        && plan["dataset"].is_string()
        && plan["choices"].is_object()
        && plan["previousAdvancedHash"].is_string()
        && plan["diff"]
            .as_array()
            .is_some_and(|diff| !diff.is_empty() && diff.iter().all(limits))
        && *plan
            == json!({
                "id": params["id"],
                "name": plan["name"],
                "storage": [],
                "choices": plan["choices"],
                "gpu": {"from": params["gpu"], "to": params["gpu"]},
                "coral": {"from": params["coral"], "to": params["coral"]},
                "lanAddress": {"from": lan, "to": lan},
                "lanNetwork": plan["lanNetwork"],
                "advanced": params["advanced"],
                "envToken": plan["envToken"],
                "previousAdvancedHash": plan["previousAdvancedHash"],
                "diff": plan["diff"],
                "dataset": plan["dataset"],
                "stepIds": ["app-configure", "app-start", "app-health"],
            })
}

/// Only memory, processors and starting with the server differ from what the
/// virtual machine has now; `generation` ties the plan to that.
fn vm_update(params: &Value, plan: &Value) -> bool {
    let all = |list: &Value, known: fn(&str) -> bool| {
        list.as_array()
            .is_some_and(|list| list.iter().all(|text| text.as_str().is_some_and(known)))
    };
    plan["vm"]["uuid"].is_string()
        && plan["generation"].is_string()
        && plan["hardware"].is_boolean()
        && all(&plan["changes"], |change| {
            change.starts_with("Memory: ")
                || change == "Processors change"
                || change.starts_with("Start with the server ")
                || change == "Do not start with the server"
        })
        // About how it was set up, which this doesn't change.
        && all(&plan["warnings"], |warning| {
            warning == "Secure Boot starts only systems signed with Microsoft's keys."
                || warning == "Windows 11 Setup refuses to install without a TPM and Secure Boot."
                || warning == "Most GPUs need UEFI to work when passed through."
                || warning.ends_with("Add the virtio-win ISO to the library.")
        })
        && *plan
            == json!({
                "vm": {"name": params["name"], "action": "update", "uuid": plan["vm"]["uuid"]},
                "generation": plan["generation"],
                "config": params["config"],
                "changes": plan["changes"],
                "commands": [],
                "live": [],
                "hardware": plan["hardware"],
                "warnings": plan["warnings"],
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Confirm, OPERATIONS};

    #[test]
    fn every_change_has_a_rule_and_none_with_a_password_is_open() {
        for (name, confirm) in OPERATIONS {
            let rules: Vec<_> = RULES.iter().filter(|(rule, _)| rule == name).collect();
            assert_eq!(rules.len(), 1, "{name} needs one rule for agents");
            assert!(
                matches!(confirm, Confirm::Session) || matches!(rules[0].1, Never),
                "{name}"
            );
        }
        assert_eq!(RULES.len(), OPERATIONS.len());
    }

    #[test]
    fn only_a_plan_known_in_full_runs() {
        let asked = json!({"id": "immich", "action": "stop"});
        let plan = json!({"id": "immich", "name": "Immich", "action": "stop"});
        let app = |level, plan: &Value| decide(level, "app-control", &asked, plan);
        assert_eq!(app(Everyday, &plan), Decision::Run);
        assert_eq!(app(AgentLevel::Look, &plan), Decision::Never);
        for (field, value) in [("id", "other"), ("action", "start"), ("new", "x")] {
            let mut changed = plan.clone();
            changed[field] = value.into();
            assert_eq!(app(Manage, &changed), Decision::Ask, "{field}");
        }
        let power = |action: &str, warnings: Value| {
            let plan = json!({"vm": {"name": "a", "action": action, "uuid": "u"},
                "warnings": warnings});
            let asked = json!({"name": "a", "action": action});
            decide(Manage, "vm-power", &asked, &plan)
        };
        assert_eq!(power("start", json!([])), Decision::Run);
        assert_eq!(power("start", json!(["Something new"])), Decision::Ask);
        assert_eq!(power("force-off", json!([])), Decision::Ask);
        let params = json!({"id": "a", "storage": {"photos": "Photos"}, "gpu": true,
            "coral": false, "lanAddress": "", "advanced": {"memoryMb": 512}});
        let plan = json!({"id": "a", "name": "A", "storage": [], "choices": {},
            "gpu": {"from": true, "to": true}, "coral": {"from": false, "to": false},
            "lanAddress": {"from": null, "to": null}, "lanNetwork": null,
            "advanced": {"memoryMb": 512}, "envToken": null, "previousAdvancedHash": "h",
            "diff": [{"field": "memoryMb", "from": "default", "to": "512 MiB"}],
            "dataset": "tank/a", "stepIds": ["app-configure", "app-start", "app-health"]});
        let limits = |plan: &Value| decide(Everyday, "app-configure", &params, plan);
        assert_eq!(limits(&plan), Decision::Run);
        for (place, value) in [
            ("/gpu/from", json!(false)),
            ("/diff/0/field", json!("ports")),
            ("/advanced/memoryMb", json!(1024)),
            ("/lanAddress/from", json!("192.168.1.9")),
            ("/storage", json!([{"key": "photos"}])),
        ] {
            let mut changed = plan.clone();
            *changed.pointer_mut(place).unwrap() = value;
            assert_eq!(limits(&changed), Decision::Ask, "{place}");
        }
        let params = json!({"name": "a", "config": {"tpm": true}});
        let plan = json!({"vm": {"name": "a", "action": "update", "uuid": "u"},
            "generation": "g", "config": {"tpm": true}, "changes": ["Processors change"],
            "commands": [], "live": [], "hardware": true, "warnings": []});
        let update = |plan: &Value| decide(Everyday, "vm-update", &params, plan);
        assert_eq!(update(&plan), Decision::Run);
        for (field, value) in [
            ("changes", json!(["Processors change", "TPM change"])),
            ("config", json!({"tpm": false})),
            ("commands", json!([["zfs"]])),
            ("warnings", json!(["Something new"])),
            ("erases", json!("disk0")),
        ] {
            let mut changed = plan.clone();
            changed[field] = value;
            assert_eq!(update(&changed), Decision::Ask, "{field}");
        }
        assert_eq!(
            decide(Manage, "no-such-change", &json!({}), &json!({})),
            Decision::Never
        );
    }
}
