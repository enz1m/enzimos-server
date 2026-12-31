//! ZFS datasets that belong outside their pool's folder. They stay unmounted, now and at every
//! start, until they are opened inside it.

use std::io::ErrorKind;
use std::path::Path;

use enzimos_server_protocol::PoolKind;
use serde::Serialize;

use super::state::{Durable, ManagedPool};
use super::{POOL_ROOT, run, try_run, way};
use crate::operation::Refusal;
use crate::vms::on_pool;

/// The `canmount` a dataset had before it was set aside. ZFS would mount it with `on`.
pub const FORMER: &str = "dev.enzim.server:former-canmount";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetAside {
    pub dataset: String,
    pub mountpoint: String,
    pub canmount: String,
}

fn own(property: &str, dataset: &str) -> Option<String> {
    let args = ["get", "-H", "-s", "local", "-o", "value", property, dataset];
    try_run("zfs", &args)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

pub fn is(dataset: &str) -> bool {
    own(FORMER, dataset).is_some()
}

fn get(property: &str, dataset: &str) -> Result<String, Refusal> {
    let args = ["get", "-H", "-o", "value", property, dataset];
    Ok(run("import-failed", "zfs", &args)?
        .trim_end_matches('\n')
        .to_owned())
}

/// Makes sure that ZFS doesn't mount `dataset`, now or at a later start. `canmount` isn't
/// inherited, so each dataset below this one needs it too.
fn keep(dataset: &str) -> Result<SetAside, Refusal> {
    let now = get("canmount", dataset)?;
    let former = own(FORMER, dataset).filter(|_| now == "noauto");
    let canmount = former.unwrap_or(now);
    let former = format!("{FORMER}={canmount}");
    let args = ["set", &former, "canmount=noauto", dataset];
    run("import-failed", "zfs", &args)?;
    if get("mounted", dataset)? != "no" {
        run("import-failed", "zfs", &["unmount", dataset])?;
    }
    if get("canmount", dataset)? != "noauto" || get("mounted", dataset)? != "no" {
        return Err(Refusal(
            "import-failed",
            format!("{dataset} doesn't stay closed"),
        ));
    }
    Ok(SetAside {
        dataset: dataset.to_owned(),
        mountpoint: get("mountpoint", dataset)?.replace(char::is_control, " "),
        canmount,
    })
}

/// A dataset and where it is mounted.
type Place = (String, String);

/// Which datasets of an imported pool to mount now, and where, parents first; and which stay
/// closed: those that belong outside its folder, those in `closed`, and those it can't tell.
/// `names` is `zfs list -H -o name -r POOL`, `listed` has
/// `name,mountpoint,canmount,keystatus`. The VM library may be elsewhere, and so may the device
/// backups dataset the backup names: it is mounted later, once checked. Locked datasets wait for
/// their key.
fn mount_plan(
    names: &str,
    listed: &str,
    closed: &[&str],
    pool: &str,
    backups: Option<&str>,
) -> Result<(Vec<Place>, Vec<String>), Refusal> {
    let root = format!("{POOL_ROOT}/{pool}");
    let rows: Vec<Vec<&str>> = listed.lines().map(|l| l.split('\t').collect()).collect();
    let mut mount = Vec::new();
    let mut outside = Vec::new();
    for name in names.lines() {
        let mut own = rows.iter().filter(|r| r[0] == name);
        // A mount point can hold tabs and line breaks.
        let row = own.next().filter(|_| own.next().is_none());
        let Some(&[_, mountpoint, canmount, keystatus]) = row.map(Vec::as_slice) else {
            if name == pool {
                return Err(Refusal("pool-conflict", format!("{name} can't be read")));
            }
            outside.push(name.to_owned());
            continue;
        };
        if matches!(mountpoint, "none" | "legacy" | "-") || canmount == "off" {
            continue;
        }
        if Some(name) == backups && mountpoint == super::backups::BACKUPS_PATH {
            continue;
        }
        let belongs = mountpoint == root
            || mountpoint.starts_with(&format!("{root}/"))
            || on_pool::is_library(name, pool, mountpoint);
        if name == pool && mountpoint != root {
            return Err(Refusal(
                "pool-conflict",
                format!("{name} would mount at {mountpoint}; not imported"),
            ));
        }
        if !belongs || closed.contains(&name) {
            outside.push(name.to_owned());
        } else if keystatus != "unavailable" {
            mount.push((name.to_owned(), mountpoint.to_owned()));
        }
    }
    mount.sort_by(|a, b| Path::new(&a.1).cmp(Path::new(&b.1)));
    Ok((mount, outside))
}

fn listed(columns: &str, dataset: &str) -> Result<String, Refusal> {
    let args = [
        "list",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-o",
        columns,
        dataset,
    ];
    run("import-failed", "zfs", &args)
}

/// Every dataset of a pool that is set aside.
pub fn all(pool: &str) -> Result<String, Refusal> {
    let args = [
        "get",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-s",
        "local",
        "-o",
        "name",
        FORMER,
        pool,
    ];
    run("import-failed", "zfs", &args)
}

/// Mounts a dataset at its own mount point and nowhere else.
fn mount_at(name: &str, place: &str, pool: &str) -> Result<(), Refusal> {
    let failed = |e: std::io::Error| Refusal("mount-failed", format!("{place}: {e}"));
    if get("mounted", name)? == "no" {
        let root = format!("{POOL_ROOT}/{pool}");
        // The library's folder isn't on the pool.
        if let Ok(rel) = Path::new(place).strip_prefix(&root) {
            let mounts = way::Datasets::mounted().map_err(failed)?;
            way::is_clear(&mounts, Path::new(&root), pool, rel).map_err(failed)?;
        } else if super::mounted_at(place) {
            return Err(Refusal("mount-failed", format!("{place} is in use")));
        }
        run("mount-failed", "zfs", &["mount", name])?;
    }
    if way::shows(place, name).map_err(failed)? {
        return Ok(());
    }
    Err(Refusal("mount-failed", format!("{name} isn't at {place}")))
}

/// Mounts the datasets of a pool that belong in its folder. Those that belong elsewhere or can't
/// be mounted there are set aside and returned. `backups` is the dataset that belongs at the
/// device backups folder.
pub fn mount_others(pool: &str, backups: Option<&str>) -> Result<Vec<SetAside>, Refusal> {
    let closed = all(pool)?;
    let (mount, outside) = mount_plan(
        &listed("name", pool)?,
        &listed("name,mountpoint,canmount,keystatus", pool)?,
        &closed.lines().collect::<Vec<_>>(),
        pool,
        backups,
    )?;
    // All of them before the first mount, which can be interrupted.
    let mut kept: Vec<SetAside> = outside.iter().map(|d| keep(d)).collect::<Result<_, _>>()?;
    for (name, place) in mount {
        if let Err(e) = mount_at(&name, &place, pool) {
            if name == pool {
                return Err(e);
            }
            tracing::warn!(dataset = name, %e, "stays closed");
            kept.push(keep(&name)?);
        }
    }
    Ok(kept)
}

/// The pool of a dataset that is set aside, whatever its name is.
pub fn find<'a>(durable: &'a Durable, dataset: &str) -> Result<&'a ManagedPool, Refusal> {
    let pool = durable
        .pools
        .iter()
        .find(|p| p.kind == PoolKind::Zfs && dataset.starts_with(&format!("{}/", p.name)))
        .ok_or_else(|| Refusal("pool-not-found", dataset.to_owned()))?;
    let args = ["list", "-H", "-t", "filesystem", "-o", "name", dataset];
    if run("dataset-not-found", "zfs", &args)?.trim_end_matches('\n') != dataset || !is(dataset) {
        return Err(Refusal(
            "request-invalid",
            format!("{dataset} already belongs in the pool's folder"),
        ));
    }
    Ok(pool)
}

/// Where `dataset` belongs now, when it can be opened inside its pool's folder instead.
pub fn openable(pool: &ManagedPool, dataset: &str) -> Result<String, Refusal> {
    let above = Path::new(dataset).ancestors().skip(1);
    for above in above.filter_map(Path::to_str).filter(|a| a.contains('/')) {
        if is(above) {
            return Err(Refusal(
                "request-invalid",
                format!("open {above} first; {dataset} is in it"),
            ));
        }
    }
    if get("keystatus", dataset)? == "unavailable" {
        return Err(Refusal("request-invalid", format!("{dataset} is locked")));
    }
    let place = format!("{POOL_ROOT}/{dataset}");
    if get("mounted", dataset)? == "no" {
        let taken = |e: &dyn std::fmt::Display| Refusal("name-taken", format!("{place}: {e}"));
        let mounts = way::Datasets::mounted().map_err(|e| taken(&e))?;
        let root = Path::new(POOL_ROOT).join(&pool.name);
        let rel = Path::new(&place)
            .strip_prefix(&root)
            .map_err(|e| taken(&e))?;
        way::is_clear(&mounts, &root, &pool.name, rel).map_err(|e| taken(&e))?;
        match std::fs::read_dir(&place).map(|mut f| f.next().is_some()) {
            Ok(true) => return Err(taken(&"it holds other files")),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(taken(&e)),
            _ => {}
        }
    }
    Ok(get("mountpoint", dataset)?.replace(char::is_control, " "))
}

/// Mounts `dataset`, and what was set aside below it, inside the pool's folder.
pub fn open(pool: &ManagedPool, dataset: &str) -> Result<(), Refusal> {
    let zfs = |args: &[&str]| run("command-failed", "zfs", args);
    let place = format!("{POOL_ROOT}/{dataset}");
    zfs(&["inherit", "mountpoint", dataset])?;
    if get("mountpoint", dataset)? != place {
        zfs(&["set", &format!("mountpoint={place}"), dataset])?;
    }
    let mut opened = Vec::new();
    for line in listed("name,mountpoint,keystatus", dataset)?.lines() {
        let [name, mountpoint, key] = line.split('\t').collect::<Vec<_>>()[..] else {
            continue;
        };
        let inside = mountpoint == place || mountpoint.starts_with(&format!("{place}/"));
        let Some(former) = own(FORMER, name).filter(|_| inside && key != "unavailable") else {
            continue;
        };
        // Datasets of an encrypted pool wait for the key at every start.
        let by_hand = former == "noauto" && key == "-";
        if by_hand && name != dataset {
            continue;
        }
        // Setting `canmount` can mount it.
        let done = mount_at(name, mountpoint, &pool.name).and_then(|()| {
            let canmount = if by_hand { "on" } else { &former };
            zfs(&["set", &format!("canmount={canmount}"), name])
        });
        if let Err(e) = done {
            keep(name)?;
            if name == dataset {
                return Err(e);
            }
            continue;
        }
        opened.push(name.to_owned());
    }
    // The dataset itself comes last, so that this can be finished after a power cut.
    for name in opened.iter().rev() {
        zfs(&["inherit", FORMER, name])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_dataset_that_belongs_elsewhere_is_left_out() {
        let names = "tank\ntank/media\ntank/docs\n";
        let plan = |media: &str, closed: &[&str]| {
            let listed = format!(
                "tank\t/srv/pools/tank\ton\t-\ntank/media\t{media}\ton\t-\n\
                 tank/docs\t/srv/pools/tank/docs\ton\t-\n"
            );
            let (mount, outside) = mount_plan(names, &listed, closed, "tank", None).unwrap();
            let mount: Vec<String> = mount.into_iter().map(|(name, _)| name).collect();
            (mount.join(" "), outside.join(" "))
        };
        let all = ("tank tank/docs tank/media".to_owned(), String::new());
        let rest = ("tank tank/docs".to_owned(), "tank/media".to_owned());
        assert_eq!(plan("/srv/pools/tank/media", &[]), all);
        assert_eq!(plan("/srv/pools/tank/media", &["tank/media"]), rest);
        for elsewhere in [
            "/srv/vm-library",
            "/etc",
            "/srv/pools/tank2",
            "/a\tb",
            "/a\nb",
        ] {
            assert_eq!(plan(elsewhere, &[]), rest);
        }
        assert!(mount_plan("tank", "tank\t/mnt/tank\ton\t-\n", &[], "tank", None).is_err());
    }
}
