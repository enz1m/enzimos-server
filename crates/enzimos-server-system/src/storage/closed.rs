//! The folders pools are mounted on. While a pool is closed, nothing may write
//! into its folder: that would fill the system disk, and be out of sight once
//! the pool is open. The same goes for the disks of an array: the merged folder
//! goes on using the folder of a disk that is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::sync::{Mutex, PoisonError};

use enzimos_server_protocol::PoolKind;
use rustix::fs::{CWD, IFlags, Mode, OFlags, fstat, ioctl_getflags, ioctl_setflags, stat};
use rustix::mount::{OpenTreeFlags, open_tree};
use serde_json::Value;

use super::state::StateFiles;
use super::{POOL_ROOT, health, mirror, run, try_run};
use crate::apps::Apps;

/// Pools that were seen closed, and whether they were open the last time.
static CLOSED: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());
static STARTING: Mutex<()> = Mutex::new(());
static REPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The system disk's folder with the pools' folders, without what is mounted
/// on them.
fn root() -> io::Result<OwnedFd> {
    below(POOL_ROOT)
}

fn below(path: &str) -> io::Result<OwnedFd> {
    let flags = OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC;
    Ok(open_tree(CWD, path, flags)?)
}

fn folder(root: &OwnedFd, pool: &str) -> io::Result<OwnedFd> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = rustix::fs::openat(root, pool, flags, Mode::empty())?;
    if fstat(&folder)?.st_dev != stat("/")?.st_dev {
        return Err(io::Error::other("not on the system disk"));
    }
    Ok(folder)
}

/// Makes the folder under every pool unwritable, also for root in a container.
/// Mounting on it still works.
pub fn protect(state: &StateFiles) {
    for pool in state.durable().pools {
        if health::pool_busy(&pool.name) {
            continue;
        }
        report(
            &pool.name,
            root().and_then(|root| protect_one(&root, &pool.name)),
        );
        let disks = |array| super::array::mounted_disks(array);
        for disk in pool.array.iter().flat_map(disks) {
            let Some((array, name)) = disk.mount.rsplit_once('/') else {
                continue;
            };
            report(
                &disk.mount,
                below(array).and_then(|root| protect_one(&root, name)),
            );
        }
    }
}

fn report(folder: &str, protected: io::Result<()>) {
    if let Err(e) = protected
        && REPORTED
            .lock()
            .expect("reported pools")
            .insert(folder.to_owned())
    {
        tracing::warn!(folder, %e, "the folder under a pool or disk stays writable");
    }
}

fn protect_one(root: &OwnedFd, pool: &str) -> io::Result<()> {
    match rustix::fs::mkdirat(root, pool, Mode::from_raw_mode(0o755)) {
        Err(e) if e != rustix::io::Errno::EXIST => return Err(e.into()),
        _ => {}
    }
    let folder = folder(root, pool)?;
    let flags = ioctl_getflags(&folder)?;
    if flags.contains(IFlags::IMMUTABLE) {
        return Ok(());
    }
    let place = format!("/proc/{}/fd/{}/.", std::process::id(), folder.as_raw_fd());
    if std::fs::read_dir(&place)?.next().is_some() {
        tracing::warn!(pool, "files lie on the system disk, under the pool");
        let _ = try_run("chattr", &["-R", "-f", "+i", &place]);
    }
    Ok(ioctl_setflags(&folder, flags | IFlags::IMMUTABLE)?)
}

/// Whether nothing is mounted on this folder and nothing is in it: a power cut
/// while a pool was being made leaves one. The caller looks at the pools that
/// are recorded.
pub fn is_leftover(pool: &str) -> bool {
    let empty = |root| {
        let folder = folder(&root, pool)?;
        let place = format!("/proc/{}/fd/{}/.", std::process::id(), folder.as_raw_fd());
        let shown = stat(format!("{POOL_ROOT}/{pool}"))?;
        let below = fstat(&folder)?;
        io::Result::Ok(
            (shown.st_dev, shown.st_ino) == (below.st_dev, below.st_ino)
                && std::fs::read_dir(place)?.next().is_none(),
        )
    };
    !super::smart_pools::workloads::is_alias(pool) && root().and_then(empty).unwrap_or(false)
}

/// Removes the empty folder of a pool that is gone.
pub fn remove(pool: &str) {
    remove_folder(&format!("{POOL_ROOT}/{pool}"));
}

/// Removes the empty folder that a pool or a disk of an array was mounted on.
pub fn remove_folder(path: &str) {
    let Some((parent, name)) = path.rsplit_once('/') else {
        return;
    };
    let writable = |root| {
        let folder = folder(&root, name)?;
        let flags = ioctl_getflags(&folder)?;
        io::Result::Ok(ioctl_setflags(&folder, flags - IFlags::IMMUTABLE)?)
    };
    let _ = below(parent).and_then(writable);
    let _ = std::fs::remove_dir(path);
}

/// Protects new pools' folders, and starts the apps of a pool that has opened.
pub fn look(state: &StateFiles) {
    protect(state);
    let pools = state.durable().pools;
    let mut closed = CLOSED.lock().expect("closed pools");
    closed.retain(|name, _| pools.iter().any(|p| p.name == *name));
    for pool in &pools {
        if mirror::is_read_only(state, pool) {
            continue;
        }
        if !super::pool_mounted(&pool.name) {
            closed.insert(pool.name.clone(), false);
            continue;
        }
        match closed.get_mut(&pool.name) {
            // What is inside the pool can be mounted a moment later.
            Some(open) if !*open && pool.kind == PoolKind::Zfs => *open = true,
            Some(_) => {
                closed.remove(&pool.name);
                let name = pool.name.clone();
                let apps = Apps::system(state.clone());
                // Whatever the apps do, no pool waits for them.
                let _ = std::thread::Builder::new()
                    .name("pool-apps".into())
                    .spawn(move || start_apps(&apps, &name));
            }
            None => {}
        }
    }
}

/// Starts the apps that couldn't start without this pool, and restarts those
/// that have the empty folder under it. Each is tried once.
fn start_apps(installed: &Apps, pool: &str) {
    let _turn = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    let path = format!("{POOL_ROOT}/{pool}");
    if try_run("systemctl", &["is-active", "docker.service"]).is_none() {
        // Asking a stopped Docker would start it.
        if Apps::docker_root().is_some_and(|root| mirror::below(&root, &path))
            && try_run("systemctl", &["is-enabled", "docker.service"]).is_some()
        {
            let _ = try_run("systemctl", &["reset-failed", "docker.service"]);
            let _ = try_run("systemctl", &["start", "docker.service"]);
        }
        return;
    }
    let mut apps = containers();
    // One that uses another's network can only start after it.
    apps.sort_by_key(|app| {
        let network = app["HostConfig"]["NetworkMode"].as_str();
        network.is_some_and(|n| n.starts_with("container:"))
    });
    for app in &apps {
        let action = if app["State"]["Running"] == true {
            if !sees_other(app, &path) {
                continue;
            }
            "restart"
        } else if kept_from_starting(app, &path) && !stopped(installed, app) {
            "start"
        } else {
            continue;
        };
        let id = app["Id"].as_str().unwrap_or_default();
        if let Err(e) = run("command-failed", "docker", &[action, id]) {
            tracing::warn!(pool, %e, "an app did not start");
        }
    }
}

fn containers() -> Vec<Value> {
    let ids = try_run("docker", &["ps", "--all", "--quiet", "--no-trunc"]).unwrap_or_default();
    let ids: Vec<&str> = ids.lines().collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let shown = try_run("docker", &[&["inspect"], ids.as_slice()].concat()).unwrap_or_default();
    serde_json::from_str(&shown).unwrap_or_default()
}

/// Where a container's folders are that have to do with `path`: outside, and
/// inside the container.
fn places(app: &Value, path: &str) -> Vec<(String, String)> {
    let mounts = app["Mounts"].as_array().into_iter().flatten();
    mounts
        .filter_map(|m| Some((m["Source"].as_str()?, m["Destination"].as_str()?)))
        .filter_map(|(source, inside)| {
            if mirror::below(source, path) {
                return Some((source.to_owned(), inside.to_owned()));
            }
            let rest = path.strip_prefix(source).filter(|r| r.starts_with('/'))?;
            Some((path.to_owned(), format!("{inside}{rest}")))
        })
        .collect()
}

fn sees_other(app: &Value, path: &str) -> bool {
    let folder = |p: &str| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let inside = format!("/proc/{}/root", app["State"]["Pid"]);
    places(app, path)
        .iter()
        .any(|(outside, place)| folder(outside) != folder(&format!("{inside}{place}")))
}

/// Whether its owner stopped the app this container belongs to. Docker keeps
/// the error of a failed start then.
fn stopped(installed: &Apps, container: &Value) -> bool {
    container["Config"]["Labels"]["com.docker.compose.project"]
        .as_str()
        .and_then(|project| project.strip_prefix("enzimos-app-"))
        .is_some_and(|id| installed.stopped(id))
}

/// Docker notes an error when a start fails. One that was running when
/// somebody stopped it has none.
fn kept_from_starting(app: &Value, path: &str) -> bool {
    app["State"]["Error"]
        .as_str()
        .is_some_and(|e| !e.is_empty())
        && !matches!(
            app["HostConfig"]["RestartPolicy"]["Name"].as_str(),
            None | Some("" | "no")
        )
        && !places(app, path).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_apps_that_the_closed_pool_kept_from_starting_are_started() {
        let app = |error: &str, policy: &str, source: &str| {
            json!({
                "State": { "Running": false, "Error": error },
                "HostConfig": { "RestartPolicy": { "Name": policy } },
                "Mounts": [{ "Source": source, "Destination": "/data" }],
            })
        };
        let starts = |a: Value| kept_from_starting(&a, "/srv/pools/tank");
        let error = "error while creating mount source path";
        assert!(starts(app(error, "unless-stopped", "/srv/pools/tank/app")));
        // Stopped by somebody, not meant to start by itself, another pool's.
        assert!(!starts(app("", "unless-stopped", "/srv/pools/tank/app")));
        assert!(!starts(app(error, "no", "/srv/pools/tank/app")));
        assert!(!starts(app(error, "always", "/srv/pools/tank2/app")));
    }
}
