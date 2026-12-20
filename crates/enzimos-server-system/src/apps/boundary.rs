//! Dataset names reserve the namespace even before folders exist. Check
//! live identities as well, including aliases and nested mount points.
use crate::operation::Refusal;
use crate::storage::{POOL_ROOT, state::StateFiles};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn denied() -> Refusal {
    Refusal(
        "app-storage",
        "This folder overlaps reserved app or Docker storage, or cannot be verified".into(),
    )
}

pub(crate) fn reserved(dataset: &str) -> bool {
    dataset
        .split('/')
        .nth(1)
        .is_some_and(|s| s == "docker" || s.starts_with("app-"))
}

pub(crate) fn directory(path: &Path) -> Result<(File, (u64, u64)), Refusal> {
    let file = File::from(crate::safe_fs::open_dir(path).map_err(|_| denied())?);
    let meta = file.metadata().map_err(|_| denied())?;
    if std::fs::canonicalize(path).map_err(|_| denied())? != path {
        return Err(denied());
    }
    Ok((file, (meta.dev(), meta.ino())))
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn distinct(a: &Path, b: &Path) -> Result<(), Refusal> {
    if overlap(a, b) {
        return Err(denied());
    }
    if !a.try_exists().map_err(|_| denied())? || !b.try_exists().map_err(|_| denied())? {
        return Ok(());
    }
    let (_, left) = directory(a)?;
    let (_, right) = directory(b)?;
    for (path, id) in [(a, right), (b, left)] {
        for parent in path.ancestors() {
            if directory(parent)?.1 == id {
                return Err(denied());
            }
        }
    }
    Ok(())
}

// Opening a ZFS snapshot automounts it beneath the dataset. Its read-only
// flag is in the superblock options even when the mount options say rw.
fn snapshot_mount(dataset: &str, relative: &Path, root: &str, line: &str) -> bool {
    let Some(snapshot) = relative
        .strip_prefix(".zfs/snapshot")
        .ok()
        .and_then(Path::to_str)
    else {
        return false;
    };
    if root != "/" || snapshot.is_empty() || snapshot.contains('/') {
        return false;
    }
    let Some((_, info)) = line.split_once(" - zfs ") else {
        return false;
    };
    let Some((source, options)) = info.split_once(' ') else {
        return false;
    };
    source == format!("{dataset}@{snapshot}") && options.split(',').any(|option| option == "ro")
}

pub(crate) fn check_share(state: &StateFiles, path: &Path) -> Result<(File, (u64, u64)), Refusal> {
    let relative = path.strip_prefix(POOL_ROOT).map_err(|_| denied())?;
    let name = relative.to_str().ok_or_else(denied)?;
    if !crate::storage::shares::valid_dataset(name) || reserved(name) {
        return Err(denied());
    }
    let opened = directory(path)?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(|_| denied())?;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let root = fields.nth(3).ok_or_else(denied)?;
        let point = fields
            .next()
            .ok_or_else(denied)?
            .replace("\\040", " ")
            .replace("\\134", "\\");
        let p = Path::new(&point);
        if let Ok(relative) = p.strip_prefix(path) {
            if snapshot_mount(name, relative, root, line) {
                continue;
            }
            // A direct ZFS dataset is a mount. A bind of another dataset,
            // a subdirectory or a mount nested below the grant is not.
            if p != path || root != "/" || !line.contains(&format!(" - zfs {name} ")) {
                return Err(denied());
            }
        }
    }
    distinct(path, Path::new("/var/lib/docker"))?;
    if let Some(engine) = super::Apps::docker_root() {
        distinct(path, Path::new(&engine))?;
    }
    for pool in state.durable_checked()?.pools {
        for dataset in pool.datasets {
            if reserved(&dataset) {
                distinct(path, &Path::new(POOL_ROOT).join(dataset))?;
            }
        }
    }
    Ok(opened)
}

pub(super) fn check_allocation(state: &StateFiles, path: &Path) -> Result<(), Refusal> {
    let mut shares = state.durable_checked()?.shares;
    shares.extend(state.runtime().imports.into_iter().flat_map(|i| i.shares));
    for share in shares {
        distinct(path, Path::new(&share.path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_matching_read_only_snapshot_may_mount_below_a_share() {
        let path = Path::new(".zfs/snapshot/earlier");
        let line = "rw,relatime - zfs tank/docs@earlier ro,xattr";
        assert!(snapshot_mount("tank/docs", path, "/", line));
        assert!(!snapshot_mount("tank/other", path, "/", line));
        assert!(!snapshot_mount("tank/docs", path, "/sub", line));
        assert!(!snapshot_mount(
            "tank/docs",
            path,
            "/",
            &line.replace("ro,", "rw,")
        ));
        assert!(!snapshot_mount(
            "tank/docs",
            Path::new("other/earlier"),
            "/",
            line
        ));
        assert!(!snapshot_mount(
            "tank/docs",
            &path.join("nested"),
            "/",
            line
        ));
    }

    #[test]
    fn reservations_do_not_depend_on_the_share_name() {
        for name in [
            "tank/docker",
            "tank/docker/overlay2",
            "tank/app-root",
            "tank/app-test/data",
        ] {
            assert!(reserved(name));
        }
        assert!(!reserved("tank/dockerfiles"));
        assert!(!reserved("tank/photos"));
    }
    #[test]
    fn both_orders_and_symlink_aliases_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("app-root");
        let other = d.path().join("share");
        std::fs::create_dir(&root).unwrap();
        assert!(distinct(&root, d.path()).is_err());
        assert!(distinct(d.path(), &root).is_err());
        std::os::unix::fs::symlink(&root, &other).unwrap();
        assert!(distinct(&root, &other).is_err());
        assert!(directory(&other).is_err());
    }
}
