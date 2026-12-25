//! What agents may change. Every change to the server is in this table, and
//! the finished plan decides, not the tool that asked for it. The switch for
//! agents, their connections, limits and rooms are no such changes: only
//! people reach those, in the dashboard.

use enzimos_server_protocol::AgentLevel::{self, Everyday};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Run,
    /// A person has to agree first.
    Ask,
    Never,
}

enum Rule {
    /// From this level on, the check decides with what was asked for and the
    /// plan. A plan it doesn't know in full is never carried out, also not
    /// when a person would agree: nobody thought about showing them that.
    Checked(AgentLevel, fn(&Value, &Value) -> Decision),
    /// Also what no tool plans yet: its check comes with the tool.
    Never,
}
use Rule::{Checked, Never};

const RULES: &[(&str, Rule)] = &[
    ("app-control", Checked(Everyday, app_control)),
    ("vm-power", Checked(Everyday, vm_power)),
    (
        "app-configure",
        Checked(Everyday, |params, plan| {
            ask_for_way_in(plan, |plan| app_configure(params, plan))
        }),
    ),
    (
        "app-update",
        Checked(Everyday, |params, plan| {
            ask_for_way_in(plan, |plan| app_update(params, plan))
        }),
    ),
    (
        "app-update-policy",
        Checked(Everyday, |params, plan| {
            ask_for_way_in(plan, |plan| app_update_policy(params, plan))
        }),
    ),
    ("vm-update", Checked(Everyday, vm_update)),
    ("snapshot-create", Checked(Everyday, snapshot_create)),
    ("vm-snapshot", Checked(Everyday, vm_snapshot)),
    ("app-install", Never),
    ("app-remove", Never),
    ("vm-delete", Never),
    ("vm-snapshot-delete", Never),
    ("share-files-open", Never),
    ("share-files-undo", Never),
    ("share-set", Never),
    ("share-remove", Never),
    ("snapshot-policy-set", Never),
    ("pool-check-run", Never),
    ("smart-pool-scrub", Never),
    ("system-power", Never),
    ("system-update", Never),
    ("network-change", Never),
    ("app-move", Never),
    ("app-restore-retry", Never),
    ("apps-web-ports", Never),
    ("array-parity", Never),
    ("array-not-restored-dismiss", Never),
    ("array-release", Never),
    ("backups-setup", Never),
    ("cache-adopt", Never),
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
    ("pool-close-read-only", Never),
    ("pool-create", Never),
    ("pool-destroy", Never),
    ("pool-open-read-only", Never),
    ("pool-remove-device", Never),
    ("pool-use-disks", Never),
    ("power-settings-set", Never),
    ("share-group-remove", Never),
    ("share-group-set", Never),
    ("smart-cache-attach", Never),
    ("smart-cache-detach", Never),
    ("smart-cache-replace", Never),
    ("smart-fast-discard", Never),
    ("smart-fast-mirror-folder-create", Never),
    ("smart-fast-mirror-one-side", Never),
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
    ("smart-folder-snapshot-delete", Never),
    ("smart-folder-snapshot-policy-set", Never),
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
    ("vm-disk-free", Never),
    ("vm-snapshot-rollback", Never),
    ("vm-usb-attach", Never),
    ("vm-usb-detach", Never),
    ("vpn-peer-remove", Never),
    ("vpn-set", Never),
];

/// The level a change needs.
pub(super) fn needed(operation: &str) -> AgentLevel {
    match RULES.iter().find(|(name, _)| *name == operation) {
        Some((_, Checked(needs, _))) => *needs,
        _ => AgentLevel::Manage,
    }
}

pub(super) fn decide(level: AgentLevel, operation: &str, params: &Value, plan: &Value) -> Decision {
    match RULES.iter().find(|(name, _)| *name == operation) {
        Some((_, Checked(needs, check))) if level >= *needs => check(params, plan),
        _ => Decision::Never,
    }
}

fn run_if(known: bool) -> Decision {
    if known {
        Decision::Run
    } else {
        Decision::Never
    }
}

/// Without some apps, neither the person nor the agent may reach the server,
/// or the home has no name lookup. The plan of a change that can cause this
/// says so, and then a person has to agree.
fn ask_for_way_in(plan: &Value, check: impl Fn(&Value) -> Decision) -> Decision {
    let mut rest = plan.clone();
    if rest["wayIn"] != true {
        return check(plan);
    }
    rest.as_object_mut().map(|rest| rest.remove("wayIn"));
    match check(&rest) {
        Decision::Run => Decision::Ask,
        other => other,
    }
}

fn app_control(params: &Value, plan: &Value) -> Decision {
    let action = params["action"].as_str();
    let known = matches!(action, Some("start" | "stop" | "restart")) && plan["name"].is_string();
    ask_for_way_in(plan, |plan| {
        run_if(
            known && *plan == json!({"id": params["id"], "name": plan["name"], "action": action}),
        )
    })
}

fn vm_power(params: &Value, plan: &Value) -> Decision {
    let known = plan["vm"]["uuid"].is_string()
        && plan["warnings"].is_array()
        && *plan
            == json!({
                "vm": {
                    "name": params["name"],
                    "action": params["action"],
                    "uuid": plan["vm"]["uuid"],
                },
                "warnings": plan["warnings"],
            });
    let quiet = plan["warnings"] == json!([]);
    match params["action"].as_str() {
        Some("start" | "shutdown" | "reboot" | "pause" | "resume") => run_if(known && quiet),
        // Loses what the guest hasn't saved.
        Some("force-off" | "reset") if known => Decision::Ask,
        _ => Decision::Never,
    }
}

/// Only the memory and processor limits differ from what the app has now.
fn app_configure(params: &Value, plan: &Value) -> Decision {
    let lan = &params["lanAddress"];
    let lan = if *lan == "" { &Value::Null } else { lan };
    let limits = |change: &Value| matches!(change["field"].as_str(), Some("memoryMb" | "cpus"));
    let known = plan["name"].is_string()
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
            });
    run_if(known)
}

fn app_update(params: &Value, plan: &Value) -> Decision {
    let mut plan = plan.clone();
    // An image a person chose stays, so there is nothing to decide about it.
    if plan["ownImage"].is_string() {
        plan.as_object_mut().map(|plan| plan.remove("ownImage"));
    }
    let known = ["name", "from", "to", "sha256", "dataset"]
        .iter()
        .all(|field| plan[*field].is_string())
        && plan
            == json!({
                "id": params["id"],
                "name": plan["name"],
                "from": plan["from"],
                "to": plan["to"],
                "sha256": plan["sha256"],
                "expansions": plan["expansions"],
                "manualMigrations": plan["manualMigrations"],
                "dataset": plan["dataset"],
                "stepIds": [
                    "app-pull", "app-snapshot", "app-start", "app-health",
                    "app-rollback-on-failure",
                ],
            });
    let same_rights = plan["expansions"] == json!([]);
    match (known, &plan["manualMigrations"]) {
        (true, Value::Bool(false)) if same_rights => Decision::Run,
        (true, Value::Bool(_)) if plan["expansions"].is_array() => Decision::Ask,
        _ => Decision::Never,
    }
}

/// Turning updates off for good is for people.
fn app_update_policy(params: &Value, plan: &Value) -> Decision {
    let known = matches!(params["policy"].as_str(), Some("notify" | "auto"))
        && plan["name"].is_string()
        && plan["from"].is_string()
        && *plan
            == json!({
                "id": params["id"],
                "name": plan["name"],
                "from": plan["from"],
                "to": params["policy"],
                "stepIds": ["app-update-policy"],
            });
    run_if(known)
}

/// Only memory, processors and starting with the server differ from what the
/// virtual machine has now; `generation` ties the plan to that.
fn vm_update(params: &Value, plan: &Value) -> Decision {
    let all = |list: &Value, known: fn(&str) -> bool| {
        list.as_array()
            .is_some_and(|list| list.iter().all(|text| text.as_str().is_some_and(known)))
    };
    let known = plan["vm"]["uuid"].is_string()
        && plan["generation"].is_string()
        && plan["hardware"].is_boolean()
        && all(&plan["changes"], |change| {
            change.starts_with("Memory: ")
                || change == "Processors change"
                || change.starts_with("Start with the server ")
                || change == "Do not start with the server"
        })
        && all(&plan["warnings"], |_| true)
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
            });
    // About how it was set up, which this doesn't change.
    let old_news = all(&plan["warnings"], |warning| {
        warning == "Secure Boot starts only systems signed with Microsoft's keys."
            || warning == "Windows 11 Setup refuses to install without a TPM and Secure Boot."
            || warning == "Most GPUs need UEFI to work when passed through."
            || warning.ends_with("Add the virtio-win ISO to the library.")
    });
    match known {
        true if old_news => Decision::Run,
        true => Decision::Ask,
        false => Decision::Never,
    }
}

fn snapshot_create(params: &Value, plan: &Value) -> Decision {
    run_if(
        *plan == json!({"dataset": params["dataset"], "name": params["name"], "takes": "snapshot"}),
    )
}

fn vm_snapshot(params: &Value, plan: &Value) -> Decision {
    let known = plan["vm"]["uuid"].is_string()
        && plan["snapshot"].is_string()
        && plan["commands"].is_array()
        && *plan
            == json!({
                "vm": {"name": params["name"], "action": "snapshot", "uuid": plan["vm"]["uuid"]},
                "snapshot": plan["snapshot"],
                "label": params["label"],
                "commands": plan["commands"],
                "warnings": plan["warnings"],
            });
    // Taking it changes nothing for a virtual machine that is running.
    let running = |warning: &Value| {
        warning
            .as_str()
            .is_some_and(|text| text.starts_with("The VM is running: "))
    };
    match plan["warnings"].as_array() {
        Some(warnings) if known && warnings.iter().all(running) => Decision::Run,
        Some(_) if known => Decision::Ask,
        _ => Decision::Never,
    }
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
            assert_eq!(app(Everyday, &changed), Decision::Never, "{field}");
        }
        let mut way_in = plan.clone();
        way_in["wayIn"] = json!(true);
        assert_eq!(app(Everyday, &way_in), Decision::Ask);
        let power = |action: &str, warnings: Value| {
            let plan = json!({"vm": {"name": "a", "action": action, "uuid": "u"},
                "warnings": warnings});
            let asked = json!({"name": "a", "action": action});
            decide(Everyday, "vm-power", &asked, &plan)
        };
        assert_eq!(power("start", json!([])), Decision::Run);
        assert_eq!(power("start", json!(["Something new"])), Decision::Never);
        assert_eq!(
            power("force-off", json!(["Like pulling the plug"])),
            Decision::Ask
        );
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
        let mut way_in = plan.clone();
        way_in["wayIn"] = json!(true);
        assert_eq!(limits(&way_in), Decision::Ask);
        for (place, value) in [
            ("/gpu/from", json!(false)),
            ("/diff/0/field", json!("ports")),
            ("/advanced/memoryMb", json!(1024)),
            ("/lanAddress/from", json!("192.168.1.9")),
            ("/storage", json!([{"key": "photos"}])),
        ] {
            let mut changed = plan.clone();
            *changed.pointer_mut(place).unwrap() = value;
            assert_eq!(limits(&changed), Decision::Never, "{place}");
        }
        let mut plan = json!({"id": "a", "name": "A", "from": "1", "to": "2", "sha256": "s",
            "expansions": [], "manualMigrations": false, "dataset": "tank/a",
            "stepIds": ["app-pull", "app-snapshot", "app-start", "app-health",
                "app-rollback-on-failure"]});
        let update = |plan: &Value| decide(Everyday, "app-update", &json!({"id": "a"}), plan);
        assert_eq!(update(&plan), Decision::Run);
        plan["manualMigrations"] = json!(true);
        assert_eq!(update(&plan), Decision::Ask);
        plan["manualMigrations"] = json!(false);
        plan["expansions"] = json!([{"kind": "device", "value": "gpu"}]);
        assert_eq!(update(&plan), Decision::Ask);
        plan["new"] = json!(true);
        assert_eq!(update(&plan), Decision::Never);
        let policy = |to: &str| {
            let plan = json!({"id": "a", "name": "A", "from": "notify", "to": to,
                "stepIds": ["app-update-policy"]});
            let params = json!({"id": "a", "policy": to});
            decide(Everyday, "app-update-policy", &params, &plan)
        };
        assert_eq!(policy("auto"), Decision::Run);
        assert_eq!(policy("off"), Decision::Never);
        let params = json!({"name": "a", "label": "Made by A"});
        let mut plan = json!({"vm": {"name": "a", "action": "snapshot", "uuid": "u"},
            "snapshot": "vm-1", "label": "Made by A", "commands": [["zfs", "snapshot"]],
            "warnings": ["The VM is running: it is like a power cut."]});
        let snapshot = |plan: &Value| decide(Everyday, "vm-snapshot", &params, plan);
        assert_eq!(snapshot(&plan), Decision::Run);
        plan["warnings"] = json!(["Something new"]);
        assert_eq!(snapshot(&plan), Decision::Ask);
        plan["label"] = json!("Safe to delete");
        assert_eq!(snapshot(&plan), Decision::Never);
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
            ("erases", json!("disk0")),
        ] {
            let mut changed = plan.clone();
            changed[field] = value;
            assert_eq!(update(&changed), Decision::Never, "{field}");
        }
        let mut warned = plan.clone();
        warned["warnings"] = json!(["Something new"]);
        assert_eq!(update(&warned), Decision::Ask);
        assert_eq!(
            decide(AgentLevel::Manage, "no-such-change", &json!({}), &json!({})),
            Decision::Never
        );
    }
}
