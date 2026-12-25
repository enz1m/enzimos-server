//! Where paired devices' backups live: one dataset on a pool, mounted at
//! [`BACKUPS_PATH`] for the API, which serves the devices' repositories.

use enzimos_server_protocol::{PoolKind, SnapshotPolicy};
use serde_json::{Value, json};

use super::state::StateFiles;
use super::{POOL_ROOT, param_str, run, try_run};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

/// Where the API finds the repositories.
pub const BACKUPS_PATH: &str = "/srv/backups";
/// The API writes nothing unless this file is present, so it never fills the
/// boot drive when the dataset is not mounted.
pub const MARKER: &str = ".enzimos-backups";
/// The account the API runs as, which owns the repositories.
const API_USER: &str = "enzimos-server";
/// Backups are already compressed and encrypted; the dataset keeps two weeks
/// of daily and two months of weekly snapshots, so even a cleanup an
/// administrator allowed can be undone for a while.
const POLICY: SnapshotPolicy = SnapshotPolicy {
    hourly: 0,
    daily: 14,
    weekly: 8,
    monthly: 0,
};

/// `backups-setup`: `{pool}`.
pub struct BackupsSetup {
    pub state: StateFiles,
}

impl Provider for BackupsSetup {
    fn name(&self) -> &'static str {
        "backups-setup"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool_name = param_str(params, "pool")?;
        let durable = self.state.durable();
        if let Some(existing) = &durable.backups {
            return Err(Refusal("already-set-up", existing.clone()));
        }
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == pool_name)
            .ok_or_else(|| Refusal("pool-not-found", pool_name.to_owned()))?;
        if pool.kind == PoolKind::Array {
            return Err(Refusal(
                "pool-unsupported",
                "backups need a ZFS or btrfs pool, which keeps daily snapshots of them".into(),
            ));
        }
        let dataset = format!("{pool_name}/backups");
        if pool.datasets.contains(&dataset) {
            return Err(Refusal("name-taken", format!("{dataset} exists")));
        }
        Ok(json!({
            "pool": pool_name,
            "dataset": dataset,
            "path": BACKUPS_PATH,
            "kind": pool.kind,
            "snapshotPolicy": POLICY,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let pool_name = param_str(&plan, "pool")?.to_owned();
                let dataset = format!("{pool_name}/backups");
                if param_str(&plan, "dataset")? != dataset {
                    return Err(Refusal("plan-invalid", dataset));
                }
                let durable = state.durable();
                if durable.backups.is_some() {
                    return Err(Refusal("plan-stale", "backups are already set up".into()));
                }
                let kind = durable
                    .pools
                    .iter()
                    .find(|p| p.name == pool_name)
                    .map(|p| p.kind)
                    .ok_or_else(|| Refusal("pool-not-found", pool_name.clone()))?;
                state.require_open(&pool_name)?;
                progress("creating");
                std::fs::create_dir_all(BACKUPS_PATH)
                    .map_err(|e| Refusal("command-failed", e.to_string()))?;
                match kind {
                    PoolKind::Zfs => {
                        let mountpoint = format!("mountpoint={BACKUPS_PATH}");
                        run(
                            "command-failed",
                            "zfs",
                            &[
                                "create",
                                "-o",
                                &mountpoint,
                                "-o",
                                "compression=off",
                                &dataset,
                            ],
                        )?;
                    }
                    PoolKind::Btrfs => {
                        let source = format!("{POOL_ROOT}/{dataset}");
                        run("command-failed", "btrfs", &["subvolume", "create", &source])?;
                        bind_mount(&source)?;
                    }
                    PoolKind::Array => {
                        return Err(Refusal("pool-unsupported", pool_name.clone()));
                    }
                }
                prepare(BACKUPS_PATH)?;
                super::settle(None, std::path::Path::new(BACKUPS_PATH))?;
                state.update_durable(|s| {
                    if let Some(pool) = s.pools.iter_mut().find(|p| p.name == pool_name) {
                        pool.datasets.push(dataset.clone());
                    }
                    s.snapshot_policies.insert(dataset.clone(), POLICY);
                    s.backups = Some(dataset.clone());
                    Ok(())
                })?;
                Ok(json!({ "dataset": dataset, "path": BACKUPS_PATH }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// After a restore: mounts the backups dataset again (a ZFS dataset keeps
/// its mount point; a btrfs subvolume needs its bind mount) and gives it to
/// the API's account, whose id is new.
pub fn restore_mount(state: &StateFiles, dataset: &str) -> Result<(), Refusal> {
    let kind = state
        .durable()
        .pools
        .iter()
        .find(|p| Some(p.name.as_str()) == dataset.split('/').next())
        .map(|p| p.kind);
    std::fs::create_dir_all(BACKUPS_PATH).map_err(|e| Refusal("command-failed", e.to_string()))?;
    match kind {
        // Only the pool's own subvolume is bound there, checked first.
        Some(PoolKind::Btrfs) => {
            let source = format!("{POOL_ROOT}/{dataset}");
            if !super::mounted_exactly(state, dataset, &source) {
                return Err(Refusal(
                    "pool-not-found",
                    format!("{dataset} isn't the pool's own subvolume; device backups stay off"),
                ));
            }
            bind_mount(&source)?
        }
        Some(PoolKind::Zfs) => {
            let _ = try_run("zfs", &["mount", dataset]);
        }
        _ => return Err(Refusal("pool-not-found", dataset.into())),
    }
    // Only the dataset itself, mounted right there, may be made ready:
    // otherwise the backups would land on the system disk under it.
    let mounted = try_run(
        "findmnt",
        &["-n", "-o", "SOURCE,FSTYPE", "--mountpoint", BACKUPS_PATH],
    )
    .unwrap_or_default();
    let (source, fstype) = mounted
        .trim()
        .rsplit_once(char::is_whitespace)
        .unwrap_or_default();
    let right = match kind {
        Some(PoolKind::Zfs) => fstype == "zfs" && source.trim() == dataset,
        // The bind mount of the pool's own subvolume, never another
        // btrfs folder such as the system disk's.
        Some(PoolKind::Btrfs) => {
            fstype == "btrfs"
                && super::mounted_exactly(state, dataset, &format!("{POOL_ROOT}/{dataset}"))
                && btrfs_bind_matches(source.trim(), &pool_source(dataset), dataset)
        }
        _ => false,
    };
    if !right {
        if kind == Some(PoolKind::Btrfs) {
            unbind();
        }
        return Err(Refusal(
            "pool-not-found",
            format!("{dataset} isn't mounted at {BACKUPS_PATH}; device backups stay off"),
        ));
    }
    prepare(BACKUPS_PATH)
}

/// The device a pool is mounted from.
fn pool_source(dataset: &str) -> String {
    let pool = dataset.split('/').next().unwrap_or_default();
    try_run(
        "findmnt",
        &[
            "-n",
            "-o",
            "SOURCE",
            "--mountpoint",
            &format!("{POOL_ROOT}/{pool}"),
        ],
    )
    .map(|s| s.trim().split('[').next().unwrap_or_default().to_owned())
    .unwrap_or_default()
}

/// Whether a bind mount's source (`/dev/sdb[/backups]`) is `dataset`'s
/// subvolume on the pool's device.
fn btrfs_bind_matches(source: &str, pool_device: &str, dataset: &str) -> bool {
    let sub = dataset
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or_default();
    let (device, inner) = source.split_once('[').unwrap_or((source, ""));
    !pool_device.is_empty()
        && !sub.is_empty()
        && device == pool_device
        && inner.trim_end_matches(']') == format!("/{sub}")
}

/// Takes back a bind mount that turned out wrong.
fn unbind() {
    let unit = "srv-backups.mount";
    let _ = try_run("systemctl", &["disable", "--now", unit]);
    let _ = std::fs::remove_file(format!("/etc/systemd/system/{unit}"));
    let _ = try_run("systemctl", &["daemon-reload"]);
}

/// Mounts a btrfs subvolume at the backups path now and at every boot.
fn bind_mount(source: &str) -> Result<(), Refusal> {
    let unit = "srv-backups.mount";
    let only_when_open = super::mirror::only_when_open(source);
    let contents = format!(
        "# Written by enzimOS Server.\n[Unit]\nDescription=enzimOS Server device backups\nRequiresMountsFor={source}\n{only_when_open}\n[Mount]\nWhat={source}\nWhere={BACKUPS_PATH}\nType=none\nOptions=bind\n\n[Install]\nWantedBy=local-fs.target\n"
    );
    let units = std::path::Path::new("/etc/systemd/system");
    std::fs::write(units.join(unit), contents)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    run("command-failed", "systemctl", &["daemon-reload"])
        .and_then(|_| run("command-failed", "systemctl", &["enable", "--now", unit]))
        .and_then(|_| super::settle(None, units))
        .inspect_err(|_| unbind())?;
    Ok(())
}

/// Gives the mounted dataset to the API's account, private to it, with the
/// marker that tells the API it is the real dataset.
fn prepare(path: &str) -> Result<(), Refusal> {
    let user = nix::unistd::User::from_name(API_USER)
        .ok()
        .flatten()
        .ok_or_else(|| Refusal("user-not-found", API_USER.into()))?;
    let fail = |e: std::io::Error| Refusal("command-failed", format!("{path}: {e}"));
    // The folder's content is the API's: nothing in it is followed.
    let dir = crate::safe_fs::open_dir(std::path::Path::new(path)).map_err(fail)?;
    let marker = crate::safe_fs::replace_file(&dir, MARKER, 0o600).map_err(fail)?;
    let (uid, gid) = (user.uid.as_raw(), user.gid.as_raw());
    crate::safe_fs::own(&marker, uid, gid, 0o600).map_err(fail)?;
    crate::safe_fs::own(&dir, uid, gid, 0o700).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pools_own_backups_subvolume_counts() {
        assert!(btrfs_bind_matches(
            "/dev/sdb[/backups]",
            "/dev/sdb",
            "fast/backups"
        ));
        // The system disk's btrfs, or another subvolume, is not it.
        assert!(!btrfs_bind_matches(
            "/dev/nvme0n1p2[/@home]",
            "/dev/sdb",
            "fast/backups"
        ));
        assert!(!btrfs_bind_matches(
            "/dev/sdb[/media]",
            "/dev/sdb",
            "fast/backups"
        ));
        assert!(!btrfs_bind_matches("/dev/sdb", "/dev/sdb", "fast/backups"));
        assert!(!btrfs_bind_matches(
            "/dev/sdb[/backups]",
            "",
            "fast/backups"
        ));
    }
}
