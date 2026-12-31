use super::*;
use crate::storage::{mounted_exactly_in, pool_mounted, set_aside, shadow};
use std::{io::ErrorKind, path::Path};

pub struct DatasetChange {
    pub state: StateFiles,
}

fn invalid(message: &str) -> Refusal {
    Refusal("request-invalid", message.into())
}
fn ordinary(name: &str) -> bool {
    !crate::apps::boundary::reserved(name)
        && !enzimos_server_vms::names::is_reserved_dataset(name)
        && !name.contains("/replica-")
}
fn properties(p: &Value) -> Result<Vec<String>, Refusal> {
    let mut args = vec![];
    if !p["quotaGiB"].is_null() {
        let n = p["quotaGiB"]
            .as_u64()
            .filter(|n| *n <= 1_048_576)
            .ok_or_else(|| invalid("Invalid quota"))?;
        args.push(if n == 0 {
            "quota=none".into()
        } else {
            format!("quota={n}G")
        });
    }
    for (key, choices) in [
        ("compression", &["off", "lz4", "zstd", "gzip"][..]),
        (
            "recordsize",
            &[
                "4K", "8K", "16K", "32K", "64K", "128K", "256K", "512K", "1M",
            ][..],
        ),
    ] {
        if !p[key].is_null() {
            let v = param_str(p, key)?;
            if !choices.contains(&v) {
                return Err(invalid("Unsupported dataset property"));
            }
            args.push(format!("{key}={v}"));
        }
    }
    if args.is_empty() {
        return Err(invalid("Choose a property to change"));
    }
    Ok(args)
}
fn identity(kind: PoolKind, target: &str) -> Result<String, Refusal> {
    if kind == PoolKind::Zfs {
        return run(
            "dataset-not-found",
            "zfs",
            &["get", "-Hp", "-o", "value", "guid", target],
        );
    }
    if std::fs::canonicalize(target).ok().as_deref() != Some(Path::new(target)) {
        return Err(invalid("Unexpected subvolume path"));
    }
    run("dataset-not-found", "btrfs", &["subvolume", "show", target])?
        .lines()
        .find_map(|s| s.trim().strip_prefix("UUID:").map(|v| v.trim().to_owned()))
        .filter(|s| !s.is_empty() && s != "-")
        .ok_or_else(|| invalid("Unknown subvolume"))
}
fn confirmation(p: &Value, object: &str) -> Result<(), Refusal> {
    if p["confirm"] != object {
        return Err(invalid("Type the exact object name to confirm"));
    }
    Ok(())
}
fn review(state: &StateFiles, d: &Durable, p: &Value) -> Result<Value, Refusal> {
    let ds = param_str(p, "dataset")?;
    state.require_unlocked(ds)?;
    let action = param_str(p, "action")?;
    if action == "open" {
        let from = set_aside::openable(set_aside::find(d, ds)?, ds)?;
        let kind = PoolKind::Zfs;
        return Ok(
            json!({"action":action,"dataset":ds,"kind":kind,"identity":identity(kind, ds)?,"mountpoint":from,"request":p}),
        );
    }
    let kind = known_dataset(d, ds)?;
    let path = format!("{POOL_ROOT}/{ds}");
    // An app's data goes with the app, but its snapshots can be in the way.
    let of_app = action == "snapshot-delete"
        && ds
            .split_once('/')
            .is_some_and(|(_, name)| name.starts_with("app-") && !name.contains('/'));
    // Something else removed the folder, or it never reached the disk.
    let gone = action == "delete"
        && kind == PoolKind::Btrfs
        && pool_mounted(ds.split('/').next().unwrap_or_default())
        && std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    if !(ordinary(ds) || of_app)
        || !(gone || mounted_exactly_in(&d.pools, ds, &path))
        || d.backups.as_deref() == Some(ds)
    {
        return Err(invalid("Choose a mounted, non-system dataset"));
    }
    let zfs = kind == PoolKind::Zfs;
    let id = match gone {
        true => None,
        false => Some(identity(kind, if zfs { ds } else { &path })?),
    };
    let mut result = json!({"action":action,"dataset":ds,"kind":kind,"identity":id});
    if zfs && matches!(action, "delete" | "rollback") {
        crate::replication::check_dataset_change(ds)?;
    }
    if matches!(action, "delete" | "rollback") {
        crate::apps::Apps::system(state.clone()).check_bindings(None, Some(Path::new(&path)))?;
        crate::apps::custom::check_storage(Some(ds), None)?;
        if d.shares
            .iter()
            .any(|s| s.source == ds || s.path == path || s.source.starts_with(&format!("{ds}/")))
        {
            return Err(invalid(
                "Remove shares on this dataset before replacing or deleting it",
            ));
        }
        if !(zfs || gone)
            && !run(
                "command-failed",
                "btrfs",
                &["subvolume", "list", "-o", &path],
            )?
            .trim()
            .is_empty()
        {
            return Err(invalid("Nested subvolumes must be moved first"));
        }
    }
    match action {
        "properties" if zfs => {
            result["properties"] = json!(properties(p)?);
        }
        "delete" => {
            confirmation(p, ds)?;
            if !zfs
                && Path::new(&btrfs_snapshot_dir(ds))
                    .try_exists()
                    .map_err(|_| invalid("Cannot check snapshots"))?
                && std::fs::read_dir(btrfs_snapshot_dir(ds))
                    .map_err(|_| invalid("Cannot check snapshots"))?
                    .next()
                    .is_some()
            {
                return Err(invalid("Delete snapshots first"));
            }
        }
        "snapshot-delete" | "rollback" | "clone" => {
            let name = param_str(p, "snapshot")?;
            // Taken before a custom app was changed, and longer than other names.
            let of_change = of_app
                && name
                    .strip_prefix("custom-")
                    .is_some_and(|id| id.bytes().all(|c| c.is_ascii_hexdigit()));
            if !(valid_name(name)
                || of_change
                || parse_auto(name).is_some()
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
                || name.starts_with("replica-")
                || !list_snapshots(d, ds).iter().any(|(n, _)| n == name)
            {
                return Err(invalid("Choose a managed snapshot"));
            }
            let object = format!("{ds}@{name}");
            let source = if zfs {
                object.clone()
            } else {
                format!("{}/{name}", btrfs_snapshot_dir(ds))
            };
            result["snapshot"] = json!(name);
            result["source"] = json!(source);
            result["snapshotIdentity"] = json!(identity(kind, &source)?);
            if action == "clone" {
                let name = param_str(p, "name")?;
                let dest = format!("{}/{name}", ds.split_once('/').unwrap().0);
                if !valid_name(name)
                    || !ordinary(&dest)
                    || Path::new(&format!("{POOL_ROOT}/{dest}"))
                        .try_exists()
                        .unwrap_or(true)
                {
                    return Err(invalid("Choose a new dataset name"));
                }
                result["target"] = json!(dest);
            } else {
                confirmation(p, &object)?;
            }
        }
        _ => return Err(invalid("Unsupported dataset action")),
    }
    result["request"] = p.clone();
    Ok(result)
}
fn apply(state: &StateFiles, d: &mut Durable, plan: &Value) -> Result<(), Refusal> {
    if &review(state, d, &plan["request"])? != plan {
        return Err(invalid("The dataset or snapshot changed. Review it again"));
    }
    let ds = param_str(plan, "dataset")?;
    if plan["action"] == "open" {
        return set_aside::open(set_aside::find(d, ds)?, ds);
    }
    let path = format!("{POOL_ROOT}/{ds}");
    let zfs = known_dataset(d, ds)? == PoolKind::Zfs;
    let source = plan["source"].as_str().unwrap_or_default();
    let z = |args: &[&str]| run("command-failed", "zfs", args).map(drop);
    let b = |args: &[&str]| run("command-failed", "btrfs", args).map(drop);
    let pool = d
        .pools
        .iter_mut()
        .find(|pool| ds.starts_with(&format!("{}/", pool.name)))
        .ok_or_else(|| invalid("Pool unavailable"))?;
    match param_str(plan, "action")? {
        "properties" => {
            let props = properties(&plan["request"])?;
            let mut args = vec!["set"];
            args.extend(props.iter().map(String::as_str));
            args.push(ds);
            z(&args)?;
        }
        "delete" => {
            if zfs {
                z(&["destroy", ds])?
            } else if !plan["identity"].is_null() {
                b(&["subvolume", "delete", "--commit-after", &path])?
            }
            pool.datasets.retain(|v| v != ds);
            d.snapshot_policies.remove(ds);
        }
        "snapshot-delete" => {
            if zfs {
                z(&["destroy", source])?
            } else {
                b(&["subvolume", "delete", source])?
            }
        }
        "clone" => {
            let target = param_str(plan, "target")?;
            if zfs {
                if pool.encrypted {
                    z(&["clone", "-o", "canmount=noauto", source, target])?;
                    z(&["mount", target])?
                } else {
                    z(&["clone", source, target])?
                }
            } else {
                b(&[
                    "subvolume",
                    "snapshot",
                    source,
                    &format!("{POOL_ROOT}/{target}"),
                ])?
            }
            pool.datasets.push(target.into());
        }
        // Never pass -r or -R. Newer snapshots and dependent clones must survive.
        "rollback" if zfs => z(&["rollback", source])?,
        "rollback" => {
            let stage = format!(
                "{POOL_ROOT}/{}/.rollback-{}",
                pool.name,
                param_str(plan, "snapshotIdentity")?
            );
            if Path::new(&stage).try_exists().unwrap_or(true) {
                return Err(invalid("Rollback staging path occupied"));
            }
            b(&["subvolume", "snapshot", source, &stage])?;
            let cwd = nix::fcntl::AT_FDCWD;
            if let Err(e) = nix::fcntl::renameat2(
                cwd,
                stage.as_str(),
                cwd,
                path.as_str(),
                nix::fcntl::RenameFlags::RENAME_EXCHANGE,
            ) {
                let _ = b(&["subvolume", "delete", &stage]);
                return Err(Refusal("command-failed", e.to_string()));
            }
            b(&["subvolume", "delete", "--commit-after", &stage])?;
        }
        _ => return Err(invalid("Unknown action")),
    }
    Ok(())
}
impl Provider for DatasetChange {
    fn name(&self) -> &'static str {
        "dataset-change"
    }
    fn plan(&self, p: &Value) -> Result<Value, Refusal> {
        let d = self.state.durable_checked()?;
        let mut plan = review(&self.state, &d, p)?;
        // Referenced bytes describe the affected version, not space freed.
        // This estimate may change while a plan is open.
        if matches!(
            plan["action"].as_str(),
            Some("delete" | "rollback" | "snapshot-delete")
        ) {
            let object = if plan["action"] == "snapshot-delete" {
                &plan["source"]
            } else {
                &plan["dataset"]
            };
            let size = if known_dataset(&d, param_str(p, "dataset")?)? == PoolKind::Zfs {
                try_run(
                    "zfs",
                    &[
                        "get",
                        "-Hp",
                        "-o",
                        "value",
                        "referenced",
                        object.as_str().unwrap_or_default(),
                    ],
                )
                .and_then(|v| v.trim().parse::<u64>().ok())
            } else {
                None
            };
            plan["affectedBytes"] = json!(size);
        }
        Ok(plan)
    }
    fn run(&self, mut plan: Value, _: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                if let Some(fields) = plan.as_object_mut() {
                    fields.remove("affectedBytes");
                }
                let _guard = crate::apps::custom::storage_guard()?;
                state.update_durable(|d| apply(&state, d, &plan))?;
                shadow::sync(&state)?;
                Ok(json!({"dataset":plan["dataset"],"action":plan["action"]}))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locked_after_review_rejects_apply_even_before_mount_probe() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateFiles::new(dir.path().join("durable"), dir.path().join("runtime"));
        state.require_unlocked("tank/docs").unwrap();
        state
            .update_runtime(|r| {
                r.locked_pools.insert("tank".into(), "fenced".into());
                Ok(())
            })
            .unwrap();
        state.require_unlocked("tank2/docs").unwrap();
        for action in ["delete", "rollback", "snapshot-delete"] {
            let request = json!({"dataset":"tank/docs","action":action});
            let mut d = Durable::default();
            assert_eq!(review(&state, &d, &request).unwrap_err().0, "pool-locked");
            assert_eq!(
                apply(&state, &mut d, &json!({"request":request}))
                    .unwrap_err()
                    .0,
                "pool-locked"
            );
        }
    }

    #[test]
    fn exact_confirmation_and_restricted_properties() {
        for value in [json!(true), json!("tank/docs"), json!("tank/docs@other")] {
            assert!(confirmation(&json!({"confirm":value}), "tank/docs@one").is_err())
        }
        assert!(confirmation(&json!({"confirm":"tank/docs@one"}), "tank/docs@one").is_ok());
        assert_eq!(
            properties(&json!({"quotaGiB":0,"recordsize":"128K","compression":"lz4"})).unwrap(),
            ["quota=none", "compression=lz4", "recordsize=128K"]
        );
        for v in [
            json!({"quotaGiB":-1}),
            json!({"quotaGiB":1.1}),
            json!({"compression":"mountpoint=/"}),
            json!({"recordsize":"1G"}),
        ] {
            assert!(properties(&v).is_err())
        }
        assert!(!ordinary("tank/app-test"));
        assert!(!ordinary("tank/docker"));
    }
}
