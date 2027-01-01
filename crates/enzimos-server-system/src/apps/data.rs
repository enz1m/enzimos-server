//! Whether an app's data folder is the one on its pool. A ZFS dataset that isn't mounted leaves an
//! empty folder behind, which must never be used, copied or deleted in its place.
use super::{Apps, PoolKind, Refusal};
use crate::storage::{mounted_exactly, try_run};
use std::path::Path;

pub(super) fn kind(apps: &Apps, pool: &str) -> Option<PoolKind> {
    let pools = apps.storage.workloads().pools;
    pools.iter().find(|p| p.name == pool).map(|p| p.kind)
}

pub(super) fn pool_of(dataset: &str) -> &str {
    dataset.split('/').next().unwrap_or_default()
}

pub(super) fn volume(apps: &Apps, dataset: &str, path: &str) -> Result<String, Refusal> {
    use crate::storage::run;
    let invalid = || {
        Refusal(
            "app-storage",
            format!("Could not identify {dataset}. Its data was left in place."),
        )
    };
    match kind(apps, pool_of(dataset)) {
        Some(PoolKind::Zfs) => {
            let id = run(
                "app-storage",
                "zfs",
                &["get", "-Hp", "-o", "value", "guid", dataset],
            )?;
            let guid = id.trim().parse::<u64>().map_err(|_| invalid())?;
            Ok(format!("zfs:{guid}"))
        }
        Some(PoolKind::Btrfs) => {
            let info = run("app-storage", "btrfs", &["subvolume", "show", path])?;
            let uuid = info
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(k, _)| k.trim() == "UUID")
                .map(|(_, v)| v.trim())
                .filter(|v| v.len() == 36)
                .ok_or_else(invalid)?;
            Ok(format!("btrfs:{uuid}"))
        }
        _ => Err(invalid()),
    }
}

/// Whether there is data, mounted or not.
pub(super) fn exists(apps: &Apps, dataset: &str, path: &str) -> Result<bool, Refusal> {
    if Path::new(path)
        .try_exists()
        .map_err(|e| Refusal("app-storage", e.to_string()))?
    {
        return Ok(true);
    }
    let pool = pool_of(dataset);
    match kind(apps, pool) {
        Some(PoolKind::Zfs) => {
            let names = crate::storage::run(
                "app-storage",
                "zfs",
                &["list", "-H", "-o", "name", "-d", "1", pool],
            )?;
            if !names.lines().any(|name| name == pool) {
                return Err(Refusal("app-storage", format!("Cannot list {pool}")));
            }
            Ok(names.lines().any(|name| name == dataset))
        }
        Some(_) => Ok(false),
        None => Err(Refusal("pool-not-found", pool.into())),
    }
}

/// Makes sure that `path` is the data itself, and mounts it if needed.
pub(super) fn open(apps: &Apps, dataset: &str, path: &str) -> Result<(), Refusal> {
    apps.storage.require_open(dataset)?;
    if mounted_exactly(&apps.storage, dataset, path) {
        return Ok(());
    }
    // Mounting over files would hide them.
    let free = match std::fs::read_dir(path) {
        Ok(mut files) => files.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if free
        && kind(apps, pool_of(dataset)) == Some(PoolKind::Zfs)
        && try_run("zfs", &["mount", dataset]).is_some()
        && mounted_exactly(&apps.storage, dataset, path)
    {
        return Ok(());
    }
    Err(Refusal(
        "app-storage",
        format!(
            "The app's data on {} isn't open, so nothing was changed. Restart the server and try again",
            pool_of(dataset)
        ),
    ))
}

/// Tells a data folder from any other that is at the same path, also after a restart.
pub(super) fn identity(path: &str) -> Result<String, Refusal> {
    use std::os::unix::fs::MetadataExt;
    let fail = |e: std::io::Error| Refusal("state-unreadable", e.to_string());
    let meta = std::fs::metadata(path).map_err(fail)?;
    let birth = meta
        .created()
        .map_err(fail)?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| Refusal("state-unreadable", e.to_string()))?;
    Ok(format!("{}:{}", meta.ino(), birth.as_nanos()))
}

/// [`open`], for data that was seen before.
pub(super) fn open_same(apps: &Apps, dataset: &str, path: &str, seen: &str) -> Result<(), Refusal> {
    open(apps, dataset, path)?;
    if volume(apps, dataset, path)? != seen {
        return Err(Refusal(
            "app-storage",
            format!("{path} is another folder than before, so it stays as it is"),
        ));
    }
    Ok(())
}
