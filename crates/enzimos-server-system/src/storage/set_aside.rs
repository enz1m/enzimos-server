//! ZFS datasets that belong outside their pool's folder. They stay unmounted, now and at every
//! start, until they are opened inside it.

use std::io::ErrorKind;
use std::path::Path;

use enzimos_server_protocol::PoolKind;
use serde::Serialize;

use super::state::{Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, run, try_run, way};
use crate::operation::Refusal;
use crate::vms::on_pool;

/// The `canmount` a dataset had before it was set aside. ZFS would mount it with `on`.
pub const FORMER: &str = "dev.enzim.server:former-canmount";

/// On a dataset that is only set aside because it couldn't be mounted, which the next start tries
/// again.
pub(super) const RETRY: &str = "dev.enzim.server:mount-again";

/// The name, `canmount`, `mountpoint`, `sharenfs` and `sharesmb` that a pool had on the system it
/// came from. A dataset without a value of its own has [`INHERIT`].
const ORIGINAL: &str = "dev.enzim.server:original-";
const INHERIT: &str = "inherit";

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
pub(super) fn keep(dataset: &str) -> Result<SetAside, Refusal> {
    let now = get("canmount", dataset)?;
    let former = own(FORMER, dataset).filter(|_| now == "noauto");
    let canmount = former.unwrap_or(now);
    let former = format!("{FORMER}={canmount}");
    run("import-failed", "zfs", &["inherit", RETRY, dataset])?;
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

/// Sets aside a dataset that belongs in its pool's folder but can't be mounted now.
pub(super) fn keep_for_now(dataset: &str) -> Result<SetAside, Refusal> {
    let kept = keep(dataset)?;
    let args = ["set", &format!("{RETRY}=yes"), dataset];
    run("import-failed", "zfs", &args)?;
    Ok(kept)
}

/// Ends [`keep_for_now`] for a dataset that is mounted again.
pub(super) fn settle(dataset: &str) -> Result<(), Refusal> {
    let Some(former) = own(FORMER, dataset) else {
        return Ok(());
    };
    let canmount = format!("canmount={former}");
    run("import-failed", "zfs", &["set", &canmount, dataset])?;
    forget_marks(dataset)
}

fn forget_marks(dataset: &str) -> Result<(), Refusal> {
    for mark in [FORMER, RETRY] {
        run("import-failed", "zfs", &["inherit", mark, dataset])?;
    }
    Ok(())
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
        if canmount == "off" {
            continue;
        }
        if matches!(mountpoint, "none" | "legacy" | "-") {
            if closed.contains(&name) {
                outside.push(name.to_owned());
            }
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
/// device backups folder. What a `foreign` system didn't open by itself, or mounted without ZFS,
/// stays closed as well. In an encrypted pool of this server, one that can't be mounted now is
/// tried again at every unlock.
pub fn mount_others(
    pool: &str,
    backups: Option<&str>,
    foreign: bool,
) -> Result<Vec<SetAside>, Refusal> {
    let aside = all(pool)?;
    let rows = listed("name,mountpoint,canmount,keystatus", pool)?;
    let by_hand = |l: &'_ str| {
        let f: Vec<&str> = l.split('\t').collect();
        foreign
            && f[0] != pool
            && (f.get(2) == Some(&"noauto") || matches!(f.get(1), Some(&("none" | "legacy"))))
    };
    let encrypted = |l: &str| l.starts_with(&format!("{pool}\t")) && !l.ends_with("\t-");
    let retries = !foreign && rows.lines().any(encrypted);
    let again = |dataset: &str| retries && own(RETRY, dataset).is_some();
    let mut closed: Vec<&str> = aside.lines().filter(|d| !again(d)).collect();
    closed.extend(
        rows.lines()
            .filter(|l| by_hand(l))
            .filter_map(|l| l.split('\t').next()),
    );
    let (mount, outside) = mount_plan(&listed("name", pool)?, &rows, &closed, pool, backups)?;
    // All of them before the first mount, which can be interrupted.
    let mut kept: Vec<SetAside> = outside.iter().map(|d| keep(d)).collect::<Result<_, _>>()?;
    for (name, place) in mount {
        if let Err(e) = mount_at(&name, &place, pool) {
            if name == pool {
                return Err(e);
            }
            tracing::warn!(dataset = name, %e, "stays closed");
            kept.push(if retries {
                keep_for_now(&name)?
            } else {
                keep(&name)?
            });
        } else if again(&name) {
            settle(&name)?;
        }
    }
    Ok(kept)
}

/// Gives a pool of another system, where it was called `name`, its folder here, and stops ZFS from
/// sharing datasets on the network by itself. The old values stay with the datasets.
pub fn bring_home(pool: &str, name: &str, canmount: &str) -> Result<(), Refusal> {
    let marker = format!("{ORIGINAL}name");
    if own(&marker, pool).is_none() {
        let args = ["set", &format!("{marker}={name}"), pool];
        run("import-failed", "zfs", &args)?;
    }
    let place = format!("{POOL_ROOT}/{pool}");
    for (property, wanted) in [("mountpoint", place.as_str()), ("canmount", canmount)] {
        if get(property, pool)? != wanted {
            replace(pool, property, wanted)?;
        }
    }
    let args = [
        "get",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-s",
        "local,received",
        "-o",
        "name,property,value",
        "sharenfs,sharesmb",
        pool,
    ];
    for line in run("import-failed", "zfs", &args)?.lines() {
        if let [name, property, now] = line.split('\t').collect::<Vec<_>>()[..]
            && now != "off"
        {
            replace(name, property, "off")?;
        }
    }
    Ok(())
}

/// `-u`: ZFS would mount every dataset that inherits a changed mount point.
fn replace(dataset: &str, property: &str, value: &str) -> Result<(), Refusal> {
    let original = original(dataset, property)?;
    let value = format!("{property}={value}");
    let mut args = vec!["set", "-u"];
    args.extend(original.as_deref());
    args.extend([value.as_str(), dataset]);
    run("import-failed", "zfs", &args).map(|_| ())
}

/// What to note before this server changes a property for the first time.
fn original(dataset: &str, property: &str) -> Result<Option<String>, Refusal> {
    let marker = format!("{ORIGINAL}{property}");
    if own(&marker, dataset).is_some() {
        return Ok(None);
    }
    let args = ["get", "-H", "-o", "source", property, dataset];
    let source = run("import-failed", "zfs", &args)?;
    // `canmount` can't be inherited.
    let value = if property == "canmount" || matches!(source.trim(), "local" | "received") {
        get(property, dataset)?
    } else {
        INHERIT.to_owned()
    };
    Ok(Some(format!("{marker}={value}")))
}

/// What the system that an open pool comes from called it, when what this server changed can be
/// put back.
pub fn former_name(state: &StateFiles, pool: &ManagedPool) -> Option<String> {
    if pool.kind != PoolKind::Zfs || super::mirror::is_read_only(state, pool) {
        return None;
    }
    own(&format!("{ORIGINAL}name"), &pool.name)
}

/// Whatever ZFS mounts of a pool while it gets its former settings back would be in this folder.
const RELEASE_ROOT: &str = "/run/enzimos-server-release";

/// The name of the ZFS pool `guid` when it is open, and whether only [`give_back`] opened it.
pub fn open_now(guid: &str) -> Result<Option<(String, bool)>, Refusal> {
    let args = ["list", "-H", "-o", "name,guid,altroot"];
    let listed = run("release-failed", "zpool", &args)?;
    Ok(listed.lines().find_map(|l| {
        let [name, id, root] = l.split('\t').collect::<Vec<_>>()[..] else {
            return None;
        };
        (id == guid).then(|| (name.to_owned(), root == RELEASE_ROOT))
    }))
}

/// Gives a closed pool the name and the properties that it had on the system it came from, and
/// closes it again as `name`. It can be repeated after an interruption.
pub fn give_back(pool: &str, guid: &str, name: &str) -> Result<(), Refusal> {
    let import = |name: &str| {
        let cache = "cachefile=none";
        let args = ["import", "-N", "-o", cache, "-R", RELEASE_ROOT, guid, name];
        run("release-failed", "zpool", &args).map(drop)
    };
    let open = match open_now(guid)? {
        Some((open, true)) => open,
        _ => import(pool).map(|()| pool.to_owned())?,
    };
    let restored = restore_properties(&open);
    super::export_pool("release-failed", &open)?;
    restored?;
    if name != open {
        import(name)?;
        super::export_pool("release-failed", name)?;
    }
    Ok(())
}

fn restore_properties(pool: &str) -> Result<(), Refusal> {
    let args = [
        "get",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-s",
        "local",
        "-o",
        "name,property,value",
        "all",
        pool,
    ];
    let listed = run("release-failed", "zfs", &args)?;
    let mut marks: Vec<[&str; 3]> = listed
        .lines()
        .filter_map(|l| <[&str; 3]>::try_from(l.split('\t').collect::<Vec<_>>()).ok())
        .filter(|[_, property, _]| *property == FORMER || property.starts_with(ORIGINAL))
        .collect();
    // A dataset that was opened and set aside again has both. The original comes last.
    marks.sort_by_key(|[_, property, _]| *property != FORMER);
    for [dataset, marker, value] in marks {
        let property = marker.strip_prefix(ORIGINAL).unwrap_or("canmount");
        if value == INHERIT {
            run("release-failed", "zfs", &["inherit", property, dataset])?;
        } else if property != "name" {
            let value = format!("{property}={value}");
            run("release-failed", "zfs", &["set", "-u", &value, dataset])?;
        }
        run("release-failed", "zfs", &["inherit", marker, dataset])?;
    }
    Ok(())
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
    if let Some(original) = original(dataset, "mountpoint")? {
        zfs(&["set", &original, dataset])?;
    }
    zfs(&["inherit", "mountpoint", dataset])?;
    if get("mountpoint", dataset)? != place {
        zfs(&["set", "-u", &format!("mountpoint={place}"), dataset])?;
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
            if own(&format!("{ORIGINAL}canmount"), name).is_none() {
                zfs(&["set", &format!("{ORIGINAL}canmount={former}"), name])?;
            }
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
        forget_marks(name)?;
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
        assert_eq!(plan("legacy", &["tank/media"]), rest);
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
