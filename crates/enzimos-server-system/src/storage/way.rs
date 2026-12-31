//! What is mounted on the way to a folder, as the kernel says. No link is followed.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use crate::safe_fs;

/// The kernel's ID of the mount that holds an open file or folder.
pub fn mount_id(fd: &OwnedFd) -> io::Result<u64> {
    use rustix::fs::{AtFlags, StatxFlags, statx};
    let st = statx(fd, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    if st.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(ErrorKind::Unsupported.into());
    }
    Ok(st.stx_mnt_id)
}

/// The ZFS datasets that are mounted as a whole, by the ID of the mount.
pub struct Datasets(HashMap<u64, String>);

impl Datasets {
    pub fn mounted() -> io::Result<Self> {
        let table = std::fs::read("/proc/thread-self/mountinfo")?;
        Ok(Self::parse(&String::from_utf8_lossy(&table)))
    }

    fn parse(table: &str) -> Self {
        let dataset = |line: &str| {
            let (mount, fs) = line.split_once(" - ")?;
            let mut mount = mount.split(' ');
            let id = mount.next()?.parse().ok()?;
            let mut fs = fs.split(' ');
            (mount.nth(2)? == "/" && fs.next()? == "zfs")
                .then(|| Some((id, fs.next()?.replace("\\040", " "))))?
        };
        Self(table.lines().filter_map(dataset).collect())
    }

    /// The dataset that is mounted there, unless only a part of it is.
    pub fn at(&self, id: u64) -> Option<&str> {
        self.0.get(&id).map(String::as_str)
    }

    fn of_pool(&self, id: u64, pool: &str) -> bool {
        self.at(id)
            .is_some_and(|d| d == pool || d.starts_with(&format!("{pool}/")))
    }
}

/// Whether a dataset can be mounted at `rel` in the folder `root` of `pool`: nothing but the
/// pool's own folders is on the way, and nothing is mounted there. What isn't there yet is made.
pub fn is_clear(mounts: &Datasets, root: &Path, pool: &str, rel: &Path) -> io::Result<()> {
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(io::Error::new(ErrorKind::InvalidInput, "not a plain path"));
    }
    let mut at = match safe_fs::open_dir(root) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        opened => opened?,
    };
    let mut id = mount_id(&at)?;
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        at = match safe_fs::open_dir_beneath(&at, Path::new(part.as_os_str())) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            opened => opened?,
        };
        let next = mount_id(&at)?;
        if next != id && (parts.peek().is_none() || !mounts.of_pool(next, pool)) {
            return Err(io::Error::new(
                ErrorKind::ResourceBusy,
                "something else is mounted there",
            ));
        }
        id = next;
    }
    Ok(())
}

/// Whether the folder `rel` of a pool shows the pool's own files: every dataset on the way to it
/// is mounted there, and nothing else is. `is_dataset` is asked about folders that aren't mounts.
pub fn is_own(
    pools: &Path,
    pool: &str,
    rel: &Path,
    is_dataset: impl Fn(&str) -> io::Result<bool>,
) -> io::Result<bool> {
    let mounts = Datasets::mounted()?;
    let mut at = safe_fs::open_dir(&pools.join(pool))?;
    let mut id = mount_id(&at)?;
    if id == mount_id(&safe_fs::open_dir(pools)?)? {
        return Ok(false);
    }
    let zfs = mounts.at(id).is_some();
    let mut name = pool.to_owned();
    for part in rel.components() {
        at = safe_fs::open_dir_beneath(&at, Path::new(part.as_os_str()))?;
        name = format!("{name}/{}", part.as_os_str().to_string_lossy());
        let next = mount_id(&at)?;
        if next != id && mounts.at(next) != Some(&name) || next == id && zfs && is_dataset(&name)? {
            return Ok(false);
        }
        id = next;
    }
    Ok(true)
}

/// Whether `dataset` is what is mounted at `place`.
pub fn shows(place: &str, dataset: &str) -> io::Result<bool> {
    let id = mount_id(&safe_fs::open_dir(Path::new(place))?)?;
    Ok(Datasets::mounted()?.at(id) == Some(dataset))
}

#[test]
fn only_real_folders_lead_to_a_dataset() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("tank/docs")).unwrap();
    std::os::unix::fs::symlink("/etc", root.join("tank/link")).unwrap();
    std::fs::write(root.join("tank/file"), "").unwrap();
    let mounts = Datasets::parse(
        "31 1 0:40 / /srv/pools/tank/my\\040docs rw - zfs tank/my\\040docs rw\n\
         32 1 0:40 /sub /srv/part rw - zfs tank/part rw\n",
    );
    assert_eq!(mounts.at(31), Some("tank/my docs"));
    assert_eq!(mounts.at(32), None);
    let clear = |rel: &str| is_clear(&mounts, &root.join("tank"), "tank", Path::new(rel)).is_ok();
    assert!(clear("docs") && clear("docs/new/deep"));
    for no in [
        "link",
        "link/new",
        "file/new",
        "../elsewhere",
        "docs/../../x",
    ] {
        assert!(!clear(no), "{no}");
    }
}
