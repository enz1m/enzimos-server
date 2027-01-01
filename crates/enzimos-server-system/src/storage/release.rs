//! `array-release`: stops using a pool, so that another system can use it, for example Unraid for
//! an adopted array. Its shares and mounts are removed and its disks are closed. Our parity
//! metadata is kept under a different name. A pool that isn't open, or whose disks are gone, is
//! forgotten with everything that was on it. What that takes is noted in [`Leaving`] with the
//! removal itself, and tried again until all of it is done.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};

use super::array::{self, SNAPRAID_CONF, SNAPRAID_STATE, UNITS, unit_name};
use super::state::{ArrayDisk, Durable, Leaving, ManagedPool, StateFiles, VmDisks};
use super::{POOL_ROOT, health, inventory, layout, param_str, run, set_aside, shares, try_run};
use crate::apps::Apps;
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::vms;
use enzimos_server_protocol::PoolKind;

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
        let review = review(&self.state, &self.apps, &pool)?;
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
            "shares": review.shares,
            "forgets": review.forgets,
            "identity": review.identity,
            "leaving": review.leaving,
            "formerName": review.former_name,
            "nameTaken": review.name_taken,
            "settingsStay": pool.kind == PoolKind::Zfs
                && self.state.durable().foreign.contains(&pool.name),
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
                let _claim = health::claim_idle(&name, "destroy").ok_or_else(|| busy(&name))?;
                release(&state, &apps, &name, &plan, &progress)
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
    state
        .durable_checked()?
        .pools
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| Refusal("pool-not-found", name.into()))
}

fn is_imported(pool: &ManagedPool) -> Result<bool, Refusal> {
    let pools = run("command-failed", "zpool", &["list", "-H", "-o", "name"])?;
    Ok(pools.lines().any(|p| p == pool.name))
}

/// Whether nobody can remove or move what is on the pool, because it is locked or its disks are
/// gone.
fn is_closed(pool: &ManagedPool) -> Result<bool, Refusal> {
    if pool.array.is_some() || pool.is_adopted_cache() {
        return Ok(false);
    }
    if pool.kind != PoolKind::Zfs {
        return Ok(!super::mounted_at(&format!("{POOL_ROOT}/{}", pool.name)));
    }
    if !is_imported(pool)? {
        return Ok(true);
    }
    let args = ["get", "-H", "-o", "value", "keystatus", &pool.name];
    Ok(run("command-failed", "zfs", &args)?.trim() == "unavailable")
}

struct Review {
    shares: Vec<String>,
    /// What this server forgets with a pool that isn't open.
    forgets: Option<Value>,
    /// Tells the pool from a later one with the same name.
    identity: Value,
    leaving: Leaving,
    /// What the system that the pool comes from called it, when its settings can be put back.
    former_name: Option<String>,
    /// Another pool here has that name, so this one keeps its present name.
    name_taken: bool,
}

fn identity(pool: &ManagedPool) -> Result<Value, Refusal> {
    let mut guid = pool.pool_guid.clone();
    if pool.kind == PoolKind::Zfs && is_imported(pool)? {
        let live = zfs_guid(&pool.name)?;
        if !guid.is_empty() && guid != live {
            let why = "another pool is open under this name";
            return Err(Refusal("plan-stale", format!("{}: {why}", pool.name)));
        }
        guid = live;
    }
    Ok(json!([pool.kind, pool.uuid, guid, pool.disks]))
}

fn zfs_guid(pool: &str) -> Result<String, Refusal> {
    let args = ["get", "-H", "-p", "-o", "value", "guid", pool];
    Ok(run("command-failed", "zpool", &args)?.trim().to_owned())
}

/// Disks can take a while to start, and their pool then opens by itself.
const DISKS_START: f64 = 180.0;

fn starting() -> bool {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split(' ').next()?.parse().ok())
        .is_none_or(|up: f64| up < DISKS_START)
}

/// The IDs of the connected disks.
fn connected() -> Result<Vec<String>, Refusal> {
    let disks = inventory::passive_checked()
        .ok_or_else(|| Refusal("command-failed", "the disks can't be listed".into()))?;
    Ok(disks.into_iter().map(|d| d.id).collect())
}

fn review(state: &StateFiles, apps: &Apps, pool: &ManagedPool) -> Result<Review, Refusal> {
    if super::unreadable::is(&pool.name) {
        return Err(Refusal(
            "pool-in-use",
            format!("{} doesn't answer. Restart the server first", pool.name),
        ));
    }
    let identity = identity(pool)?;
    let former_name = set_aside::former_name(state, pool);
    let name_taken = match &former_name {
        Some(name) if *name != pool.name => {
            let open = run("command-failed", "zpool", &["list", "-H", "-o", "name"])?;
            state.durable_checked()?.has_pool(name) || open.lines().any(|p| p == name)
        }
        _ => false,
    };
    let close_as = former_name
        .as_ref()
        .map(|name| if name_taken { &pool.name } else { name }.clone());
    let mut leaving = Leaving::new(pool.clone(), close_as);
    if pool.pool_guid.is_empty() {
        leaving.pool.pool_guid = identity[2].as_str().unwrap_or_default().to_owned();
    }
    if !is_closed(pool)? {
        if pool.kind == PoolKind::Zfs {
            crate::replication::deletion_review(&pool.name)?;
        }
        return Ok(Review {
            shares: unused(state, apps, pool)?,
            forgets: None,
            identity,
            leaving,
            former_name,
            name_taken,
        });
    }
    if starting() {
        return Err(Refusal(
            "disks-starting",
            format!("{} can still open by itself", pool.name),
        ));
    }
    crate::apps::custom::check_storage(Some(&pool.name), None)?;
    super::mirror::check_no_vms(pool)?;
    let mut deps = layout::dependents(state, apps, pool)?;
    deps.shares.sort();
    let durable = state.durable_checked()?;
    let given = || durable.vm_disks.iter().filter(|v| v.pool == pool.name);
    let mut vms = vms::on_pool::defined(&pool.name)?;
    vms.extend(deps.vms);
    vms.extend(given().map(|v| v.vm.clone()));
    let here = connected()?;
    let missing: Vec<&String> = pool.disks.iter().filter(|d| !here.contains(d)).collect();
    let list = |apps: &[(String, String)]| -> (Vec<String>, Vec<String>) {
        let mut apps = apps.to_vec();
        apps.sort();
        apps.into_iter().unzip()
    };
    let installations = |ids: Vec<String>| -> BTreeMap<String, String> {
        ids.into_iter()
            .filter_map(|id| Some((id.clone(), apps.installation(&id)?)))
            .collect()
    };
    let (app_ids, app_names) = list(&deps.apps);
    let (stop_ids, stop_names) = list(&deps.folder_users);
    let (docker_ids, docker_names) = list(&deps.docker_users);
    let disks: BTreeSet<&String> = given().flat_map(VmDisks::all).collect();
    let forgets = json!({
        "apps": app_names,
        "stops": stop_names,
        "docker": docker_names,
        "vms": vms,
        "vmDisks": disks,
        "missing": missing,
        "backups": deps.backups,
    });
    leaving.apps = installations(app_ids);
    leaving.stop = installations(stop_ids);
    leaving.restart = docker_ids;
    leaving.vms = vms.into_iter().collect();
    leaving.docker = deps.docker;
    Ok(Review {
        forgets: Some(forgets),
        shares: deps.shares,
        identity,
        leaving,
        former_name,
        name_taken,
    })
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
    let used = [deps.apps, deps.folder_users, deps.docker_users].concat();
    let mut users: Vec<String> = used.into_iter().map(|(_, name)| name).collect();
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
    let review = review(state, apps, &pool)?;
    let shares = &review.shares;
    if plan["identity"] != review.identity {
        return Err(Refusal(
            "plan-stale",
            format!("{name} is another pool than the one in the review"),
        ));
    }
    if plan["shares"] != json!(shares)
        || plan["forgets"] != json!(review.forgets)
        || plan["leaving"] != json!(review.leaving)
    {
        return Err(Refusal(
            "plan-stale",
            format!("what uses {name} changed since the review"),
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
    for share in shares {
        let _ = try_run("smbcontrol", &["smbd", "close-share", share]);
    }
    progress("array-release-close");
    let durable = state.durable();
    array::close_unfinished(&durable, &pool);
    if let Err(e) = applied
        .and_then(|_| keep_content(&pool, &lost(&durable, &pool)))
        .and_then(|_| {
            if review.forgets.is_some() && !is_closed(&pool)? {
                return Err(Refusal("plan-stale", format!("{name} just opened")));
            }
            close(state, &pool)
        })
        .and_then(|_| disable(&pool))
        .and_then(|_| {
            state.update_durable(|s| {
                s.shares.retain(|x| !shares.contains(&x.name));
                layout::forget_records(s, name);
                s.leaving.push(review.leaving.clone());
                Ok(())
            })
        })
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
    let _ = state.update_runtime(|r| {
        r.locked_pools.remove(name);
        Ok(())
    });
    crate::apps::models::forget(&pool);
    super::pools::forget_waits(name);
    finish(state, apps, review.leaving, false).map_err(|e| {
        let why = "is no longer used here, but not everything is done. The server tries it again";
        Refusal(e.0, format!("{name} {why}: {}", e.1))
    })?;
    Ok(json!({ "released": name }))
}

/// The refusal to use a pool, its name or its disks before it is completely forgotten.
pub fn unfinished(name: &str) -> Refusal {
    Refusal(
        "operation-running",
        format!("{name} isn't completely removed from this server yet"),
    )
}

/// Does what is left to do for a pool that this server stopped using. It can be repeated. The
/// `last` time it leaves out what still fails, because until then nobody can import the pool.
fn finish(state: &StateFiles, apps: &Apps, mut left: Leaving, last: bool) -> Result<(), Refusal> {
    let pool = left.pool.clone();
    let mut failed = None;
    let mut done = |result: Result<(), Refusal>| match result {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(pool = pool.name, %e, last, "not completely removed yet");
            if !last {
                failed.get_or_insert(e);
            }
            last
        }
    };
    let docker = left.docker;
    left.apps
        .retain(|id, was| !done(apps.remove_from_gone(id, was, docker)));
    left.stop
        .retain(|id, was| !done(apps.stop_for_gone(id, was, docker)));
    if done(vms::on_pool::undefine(&pool.name, &left.vms)) {
        left.vms.clear();
    }
    if left.docker && left.apps.is_empty() && left.stop.is_empty() {
        let root = format!("{POOL_ROOT}/{}/", pool.name);
        let was_here = Apps::docker_root().is_some_and(|r| r.starts_with(&root));
        let moved = if was_here {
            Apps::forget_docker_root()
        } else {
            Ok(())
        };
        left.docker = !done(moved.and_then(|()| apps.start_without_docker_files(&left.restart)));
    }
    left.settled = left.settled
        || done(
            forget(&pool)
                .and_then(|()| close_again(&pool))
                .and_then(|()| uncache(state, &pool)),
        );
    if done(give_back(state, &left)) {
        left.give_back = None;
    }
    let same = |l: &Leaving| l.pool == pool;
    if let Some(e) = failed {
        state.update_durable(|s| {
            s.leaving
                .iter_mut()
                .filter(|l| same(l))
                .for_each(|l| *l = left.clone());
            Ok(())
        })?;
        return Err(e);
    }
    vms::disks::free(
        state,
        |p| p == pool.name,
        |s| s.leaving.retain(|l| !same(l)),
    )
}

/// Puts back the former settings of a ZFS pool, unless its disks are gone meanwhile.
fn give_back(state: &StateFiles, left: &Leaving) -> Result<(), Refusal> {
    let (Some(name), pool) = (&left.give_back, &left.pool) else {
        return Ok(());
    };
    let here = connected()?;
    if !pool.disks.iter().any(|d| here.contains(d)) {
        if starting() {
            return Err(Refusal(
                "disks-starting",
                "its disks aren't there yet".into(),
            ));
        }
        tracing::warn!(pool = pool.name, "its disks are gone, so its settings stay");
        return Ok(());
    }
    // Another pool can have got the name since the review.
    let own = format!("{name}\t{}", pool.pool_guid);
    let open = run(
        "release-failed",
        "zpool",
        &["list", "-H", "-o", "name,guid"],
    )?;
    let mut open = open.lines().filter(|l| *l != own);
    let taken = state
        .durable_checked()?
        .pools
        .iter()
        .any(|p| p.name == *name)
        || open.any(|l| l.split('\t').next() == Some(name));
    let name = if taken { &pool.name } else { name };
    let given_back = set_aside::give_back(&pool.name, &pool.pool_guid, name);
    inventory::forget_labels();
    given_back
}

/// Closes a ZFS pool that something else opened meanwhile.
fn close_again(pool: &ManagedPool) -> Result<(), Refusal> {
    if pool.kind != PoolKind::Zfs || pool.pool_guid.is_empty() {
        return Ok(());
    }
    match set_aside::open_now(&pool.pool_guid)? {
        Some((name, false)) => super::export_pool("release-failed", &name),
        _ => Ok(()),
    }
}

/// Takes a pool that couldn't be exported out of the file whose pools the next start opens.
fn uncache(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    let file = super::CACHE_FILE.trim_start_matches("cachefile=");
    let line = format!("name: '{}'", pool.name);
    // One that can't be read is written again as well.
    let cached = || {
        pool.kind == PoolKind::Zfs
            && Path::new(file).exists()
            && try_run("zdb", &["-C", "-U", file])
                .is_none_or(|c| c.lines().any(|l| l.trim() == line))
    };
    if !cached() {
        return Ok(());
    }
    // ZFS writes the file with the pools that are open. Others that are recorded open when the
    // server finds their disks.
    let open = run("command-failed", "zpool", &["list", "-H", "-o", "name"])?;
    let pools = state.durable_checked()?.pools;
    let Some(other) = open.lines().find(|o| pools.iter().any(|p| p.name == *o)) else {
        return std::fs::remove_file(file)
            .map_err(|e| Refusal("state-write-failed", format!("{file}: {e}")));
    };
    run(
        "command-failed",
        "zpool",
        &["set", super::CACHE_FILE, other],
    )?;
    for _ in 0..20 {
        if !cached() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(Refusal(
        "command-failed",
        format!("{line} can still be in {file}"),
    ))
}

/// How often a cleanup is tried, once a minute, before it ends without what still fails.
const TRIES: u32 = 60;

/// Finishes what a power cut or a failure left, now and until nothing is left.
pub fn watch(state: &StateFiles, apps: &Apps) {
    let mut tries: BTreeMap<String, u32> = BTreeMap::new();
    loop {
        for Leaving { pool, .. } in state.durable().leaving {
            let Some(_claim) = health::claim_idle(&pool.name, "destroy") else {
                continue;
            };
            // It can be done by now.
            let left = state.durable().leaving.into_iter().find(|l| l.pool == pool);
            let tried = tries.entry(pool.name.clone()).or_default();
            *tried += 1;
            match left.map(|left| finish(state, apps, left, *tried >= TRIES)) {
                Some(Err(e)) => tracing::warn!(pool = pool.name, %e, "trying again later"),
                _ => *tried = 0,
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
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
    if pool.kind == PoolKind::Zfs {
        return if is_imported(pool)? {
            super::export_pool("pool-in-use", &pool.name)
        } else {
            Ok(())
        };
    }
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
    if pool.kind == PoolKind::Zfs && pool.encrypted {
        super::pool_crypto::mount_zfs_pool_datasets(&pool.name, &pool.datasets)?;
    } else if pool.kind == PoolKind::Zfs {
        super::pools::mount_all(&pool.name);
    }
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

/// Removes what this server kept for the pool on its own disk.
fn forget(pool: &ManagedPool) -> Result<(), Refusal> {
    let gone = |removed: std::io::Result<()>| match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(Refusal("state-write-failed", e.to_string()))
        }
        _ => Ok(()),
    };
    if pool.array.is_some() {
        for path in mounts(pool) {
            let unit = unit_name(&path)?;
            gone(std::fs::remove_file(format!("{UNITS}/{unit}")))?;
            super::closed::remove_folder(&path);
        }
    } else {
        super::closed::remove(&pool.name);
    }
    let _ = std::fs::remove_dir(format!("{}/{}", array::ARRAY_ROOT, pool.name));
    gone(super::file_rights::forget(pool))?;
    if pool
        .array
        .as_ref()
        .is_some_and(|a| array::used_parity(a).is_some())
    {
        gone(std::fs::remove_file(SNAPRAID_CONF))?;
        gone(std::fs::remove_dir_all(SNAPRAID_STATE))?;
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
