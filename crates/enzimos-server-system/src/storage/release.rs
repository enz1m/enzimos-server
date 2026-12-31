//! `array-release`: stops using an adopted array or cache, so that it can go
//! back to Unraid. Its shares and mounts are removed and its disks are closed. Our parity metadata is kept under a different name.

use std::path::Path;

use serde_json::{Value, json};

use super::array::{self, SNAPRAID_CONF, SNAPRAID_STATE, UNITS, unit_name};
use super::state::{ArrayDisk, Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, health, layout, param_str, run, shares, try_run};
use crate::apps::Apps;
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// `array-release`: `{pool, giveUp: [disk id]}`. `giveUp` names the disks whose
/// files only the parity can still bring back.
pub struct ArrayRelease {
    pub state: StateFiles,
    pub apps: Apps,
}

impl Provider for ArrayRelease {
    fn name(&self) -> &'static str {
        "array-release"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find(&self.state, param_str(params, "pool")?)?;
        if health::pool_busy(&pool.name) {
            return Err(busy(&pool.name));
        }
        let shares = unused(&self.state, &self.apps, &pool)?;
        let lost = lost(&self.state.durable(), &pool);
        let given_up: Vec<String> =
            serde_json::from_value(params["giveUp"].clone()).unwrap_or_default();
        if lost.iter().any(|id| !given_up.contains(id)) {
            return Err(Refusal(
                "confirmation-required",
                format!(
                    "the files on disk {} can only be brought back by replacing it first. Confirm that you give them up",
                    names(&lost)
                ),
            ));
        }
        Ok(json!({
            "pool": pool.name,
            "lost": lost,
            "shares": shares,
            "releases": true,
            "parity": pool.array.as_ref().map(|a| a.parity_mode.clone()),
            "stepIds": ["array-release-shares", "array-release-close"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        let apps = self.apps.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let name = param_str(&plan, "pool")?.to_owned();
                let key = format!("{name}/destroy");
                if health::pool_busy(&name) || !health::claim(&key) {
                    return Err(busy(&name));
                }
                let released = release(&state, &apps, &name, &plan, &progress);
                health::release(&key);
                released
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn busy(name: &str) -> Refusal {
    Refusal(
        "operation-running",
        format!("{name} is busy with a check or a replacement"),
    )
}

fn find(state: &StateFiles, name: &str) -> Result<ManagedPool, Refusal> {
    let pool = state
        .durable_checked()?
        .pools
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.into()))?;
    if pool.array.is_none() && !pool.is_adopted_cache() {
        return Err(Refusal(
            "request-invalid",
            format!("{name} was not adopted"),
        ));
    }
    Ok(pool)
}

/// The data disks whose files only the parity can still bring back: missing, or
/// not completely replaced yet.
fn lost(durable: &Durable, pool: &ManagedPool) -> Vec<String> {
    let Some(array) = pool.array.as_ref() else {
        return Vec::new();
    };
    if array::used_parity(array).is_none() {
        return Vec::new();
    }
    let replaced = durable.rebuilding_array(&pool.name);
    array
        .disks
        .iter()
        .filter(|d| !Path::new(&d.by_id).exists() || replaced.iter().any(|(_, r)| r.old == d.id))
        .map(|d| d.id.clone())
        .collect()
}

fn names(disks: &[String]) -> String {
    let names: Vec<&str> = disks
        .iter()
        .map(|id| super::replace::id_needle(id))
        .collect();
    names.join(", ")
}

/// The array's shares, when nothing else uses it.
fn unused(state: &StateFiles, apps: &Apps, pool: &ManagedPool) -> Result<Vec<String>, Refusal> {
    crate::apps::custom::check_storage(Some(&pool.name), None)?;
    let deps = layout::dependents(state, apps, pool)?;
    let mut users: Vec<String> = deps.apps.into_iter().map(|(_, name)| name).collect();
    users.extend(deps.docker_users);
    users.extend(deps.vms);
    users.extend(deps.library_vms);
    if !users.is_empty() || deps.docker || deps.backups.is_some() {
        if deps.backups.is_some() {
            users.push("the backups of other devices".into());
        }
        if deps.docker {
            users.push("Docker".into());
        }
        return Err(Refusal(
            "pool-in-use",
            format!(
                "{} is still used by {}. Remove or move these first",
                pool.name,
                users.join(", ")
            ),
        ));
    }
    super::mirror::check_no_vms(pool)?;
    let mut shares = deps.shares;
    shares.sort();
    Ok(shares)
}

fn release(
    state: &StateFiles,
    apps: &Apps,
    name: &str,
    plan: &Value,
    progress: &ProgressFn,
) -> Result<Value, Refusal> {
    let pool = find(state, name)?;
    let _guard = crate::apps::custom::storage_guard()?;
    let shares = unused(state, apps, &pool)?;
    if plan["shares"] != json!(shares) {
        return Err(Refusal(
            "plan-stale",
            format!("the shares of {name} changed since the review"),
        ));
    }
    if plan["lost"] != json!(lost(&state.durable(), &pool)) {
        return Err(Refusal(
            "plan-stale",
            format!("the disks of {name} changed since the review"),
        ));
    }
    progress("array-release-shares");
    // Withdraw exports in /run. The shares and the pool disappear together
    // in the durable record, or both come back after an interrupted release.
    let saved =
        state.update_runtime(|r| Ok(r.locked_pools.insert(name.into(), "releasing".into())))?;
    let applied = shares::apply(state);
    for share in &shares {
        let _ = try_run("smbcontrol", &["smbd", "close-share", share]);
    }
    progress("array-release-close");
    let durable = state.durable();
    array::close_unfinished(&durable, &pool);
    if let Err(e) = applied
        .and_then(|_| keep_content(&pool, &lost(&durable, &pool)))
        .and_then(|_| close(state, &pool))
        .and_then(|_| disable(&pool))
    {
        // Still this server's: open again as before.
        let _ = state.update_runtime(|r| {
            if let Some(reason) = saved {
                r.locked_pools.insert(name.into(), reason);
            } else {
                r.locked_pools.remove(name);
            }
            Ok(())
        });
        if !array::rebuilding_data(&durable, &pool) {
            let _ = open(&pool);
        }
        let _ = shares::apply(state);
        return Err(e);
    }
    let prefix = format!("{name}/");
    state.update_durable(|s| {
        s.shares.retain(|x| !shares.contains(&x.name));
        s.pools.retain(|p| p.name != name);
        s.snapshot_policies.retain(|k, _| !k.starts_with(&prefix));
        s.checks.retain(|k, _| !k.starts_with(&prefix));
        s.replacements.retain(|_, r| r.pool != name);
        s.stopped.remove(name);
        s.not_restored.remove(name);
        s.gone_files.remove(name);
        Ok(())
    })?;
    let _ = state.update_runtime(|r| {
        r.locked_pools.remove(name);
        Ok(())
    });
    crate::apps::models::forget(&pool);
    forget(&pool)?;
    Ok(json!({ "released": name, "shares": shares }))
}

/// Every disk of the array this server opened, the parity disk last.
fn members(pool: &ManagedPool) -> Vec<&ArrayDisk> {
    pool.array.iter().flat_map(array::mounted_disks).collect()
}

/// The mount points, the merged view first.
fn mounts(pool: &ManagedPool) -> Vec<String> {
    std::iter::once(format!("{POOL_ROOT}/{}", pool.name))
        .chain(members(pool).iter().map(|d| d.mount.clone()))
        .collect()
}

// Only move an exact copy of our private SnapRAID state. Leave foreign
// content and partial syncs alone: a future setup will name the conflict.
fn keep_content(pool: &ManagedPool, lost: &[String]) -> Result<(), Refusal> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let Some(a) = pool
        .array
        .as_ref()
        .filter(|a| array::used_parity(a).is_some())
    else {
        return Ok(());
    };
    let fail = |e: std::io::Error| Refusal("command-failed", e.to_string());
    'disk: for d in &a.disks {
        if lost.contains(&d.id) {
            continue;
        }
        array::verify_mount(d).map_err(|_| {
            Refusal("pool-not-mounted", format!(
                "Unlock and open {} before you stop using it. If disk {} has failed, disconnect it and review the missing disk first.",
                pool.name, d.id
            ))
        })?;
        let path = Path::new(&d.mount).join(".snapraid.content");
        let open = |path: &Path| {
            std::fs::File::options()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(path)
        };
        let mut copy = match open(&path) {
            Ok(f) => f,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(nix::libc::ELOOP) =>
            {
                continue;
            }
            Err(e) => return Err(fail(e)),
        };
        let mut ours = match open(&Path::new(SNAPRAID_STATE).join("snapraid.content")) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(fail(e)),
        };
        let m = copy.metadata().map_err(fail)?;
        if !m.is_file() || m.len() == 0 || m.len() != ours.metadata().map_err(fail)?.len() {
            continue;
        }
        let mut x = [0; 16384];
        let mut y = [0; 16384];
        loop {
            let n = ours.read(&mut x).map_err(fail)?;
            if n == 0 {
                break;
            }
            copy.read_exact(&mut y[..n]).map_err(fail)?;
            if x[..n] != y[..n] {
                continue 'disk;
            }
        }
        let to = path.with_file_name(format!(
            ".enzimos-old-content-{}",
            getrandom::u64().map_err(|e| Refusal("internal", e.to_string()))?
        ));
        renameat_with(CWD, &path, CWD, &to, RenameFlags::NOREPLACE).map_err(|e| fail(e.into()))?;
    }
    Ok(())
}

fn close(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let _models = crate::apps::models::withdraw(pool);
    if pool.array.is_none() {
        return super::mirror::close_to_delete(state, pool);
    }
    for path in mounts(pool) {
        // Programs may take a moment to let go of their files.
        for attempt in 0.. {
            let _ = try_run("systemctl", &["stop", &unit_name(&path)?]);
            if !super::mounted_at(&path) {
                break;
            }
            let _ = try_run("umount", &[&path]);
            if attempt == 10 {
                return Err(Refusal(
                    "pool-in-use",
                    format!("{} is still in use. Nothing was changed", pool.name),
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    members(pool)
        .iter()
        .filter(|d| d.encrypted)
        .try_for_each(|d| super::unraid::close(&d.mapper))
}

/// Mounts again what [`close`] had unmounted. Closed encrypted disks wait for
/// the passphrase.
fn open(pool: &ManagedPool) -> Result<(), Refusal> {
    if pool.array.is_none() {
        // It is open again already.
        return Ok(());
    }
    for path in mounts(pool).iter().rev() {
        run("mount-failed", "systemctl", &["start", &unit_name(path)?])?;
    }
    Ok(())
}

fn disable(pool: &ManagedPool) -> Result<(), Refusal> {
    if pool.array.is_some() {
        for path in mounts(pool) {
            let unit = unit_name(&path)?;
            if Path::new(&format!("{UNITS}/{unit}")).exists()
                || Path::new(&format!("{UNITS}/multi-user.target.wants/{unit}")).is_symlink()
            {
                run("command-failed", "systemctl", &["disable", &unit])?;
            }
        }
        std::fs::File::open(UNITS)
            .and_then(|dir| rustix::fs::syncfs(&dir).map_err(std::io::Error::from))
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
    }
    Ok(())
}

/// A cut before adoption or after release can leave disabled unit files.
/// Only discard our generated units, with readable ownership and no mount.
pub fn clean_units(state: &StateFiles) -> Result<(), Refusal> {
    let d = state.durable_checked()?;
    let mut changed = false;
    let fail = |e: std::io::Error| Refusal("command-failed", e.to_string());
    for entry in std::fs::read_dir(UNITS).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let file = entry.path();
        if file.extension().is_none_or(|s| s != "mount")
            || !entry.file_type().map_err(fail)?.is_file()
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if !matches!(
            text.lines().next(),
            Some(
                "# Written by enzimOS Server: a disk of an adopted array."
                    | "# Written by enzimOS Server: the merged view of an adopted array."
            )
        ) {
            continue;
        }
        let Some(path) = text.lines().find_map(|s| s.strip_prefix("Where=")) else {
            continue;
        };
        let Some(name) = [array::ARRAY_ROOT, POOL_ROOT]
            .iter()
            .find_map(|root| path.strip_prefix(&format!("{root}/")))
            .and_then(|rest| rest.split('/').next())
        else {
            continue;
        };
        if d.pools
            .iter()
            .any(|p| p.name == name && mounts(p).iter().any(|m| m == path))
            || super::mounted_at(path)
            || entry.file_name() != std::ffi::OsStr::new(&unit_name(path)?)
        {
            continue;
        }
        run(
            "command-failed",
            "systemctl",
            &["disable", &unit_name(path)?],
        )?;
        std::fs::remove_file(file).map_err(fail)?;
        changed = true;
    }
    if changed {
        run("command-failed", "systemctl", &["daemon-reload"])?;
    }
    Ok(())
}

/// Removes what this server kept for the array on its own disk.
fn forget(pool: &ManagedPool) -> Result<(), Refusal> {
    let units = if pool.array.is_some() {
        mounts(pool)
    } else {
        Vec::new()
    };
    for path in units {
        let unit = unit_name(&path)?;

        let _ = std::fs::remove_file(format!("{UNITS}/{unit}"));
        super::closed::remove_folder(&path);
    }
    let _ = std::fs::remove_dir(format!("{}/{}", array::ARRAY_ROOT, pool.name));
    let _ = super::file_rights::forget(pool);
    if pool
        .array
        .as_ref()
        .is_some_and(|a| array::used_parity(a).is_some())
        && Path::new(SNAPRAID_CONF).exists()
    {
        let _ = std::fs::remove_file(SNAPRAID_CONF);
        let _ = std::fs::remove_dir_all(SNAPRAID_STATE);
    }
    run("command-failed", "systemctl", &["daemon-reload"]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_parity_can_bring_back_missing_and_unfinished_disks() {
        let disk = |id: &str, by_id: &str| {
            json!({
                "id": id, "byId": by_id, "filesystem": "xfs", "sizeBytes": 1, "mount": "/srv/none",
                "encrypted": false, "key": "", "mapper": "",
            })
        };
        let durable = |parity: &str| -> Durable {
            serde_json::from_value(json!({
                "pools": [{
                    "name": "p", "kind": "array", "layout": "single",
                    "disks": ["here", "gone", "replaced", "parity"],
                    "array": {
                        "source": "unraid", "parityMode": parity, "parityDisk": disk("parity", "/none"),
                        "disks": [disk("here", "/"), disk("gone", "/none"), disk("replaced", "/")],
                    },
                }],
                "replacements": { "new": { "pool": "p", "old": "replaced", "partition": "x" } },
            }))
            .expect("a state")
        };
        let (with, without) = (durable("snapraid"), durable("none"));
        assert_eq!(lost(&with, &with.pools[0]), ["gone", "replaced"]);
        assert!(lost(&without, &without.pools[0]).is_empty());
    }
}
