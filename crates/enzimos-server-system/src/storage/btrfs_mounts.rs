//! Which Btrfs is mounted where, as the kernel says. `findmnt` looks up the ID
//! on the one disk that the mount shows as its source. Once that disk is gone,
//! it finds none, though the other disks keep the file system open.

use std::io::Result;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Mount {
    /// Only Btrfs has one.
    pub subvolume: Option<u64>,
    pub read_only: bool,
}

/// Everything mounted at exactly this path.
pub(crate) fn at(path: &str) -> Result<Vec<Mount>> {
    let table = std::fs::read_to_string("/proc/thread-self/mountinfo")?;
    Ok(parse(&table, path))
}

/// The kernel's ID of the mount at exactly this path when it shows that
/// subvolume, and whether it is read-only. The table of mounts names every
/// subvolume, which the kernel can have to read from a disk. This never does.
pub(crate) fn shown(path: &str, uuid: &str, subvolume: u64) -> Result<Option<(u64, bool)>> {
    use rustix::fs::{AtFlags, Mode, OFlags, StatVfsMountFlags, StatxAttributes, StatxFlags};
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = rustix::fs::open(path, flags, Mode::empty())?;
    let what = StatxFlags::BASIC_STATS | StatxFlags::MNT_ID;
    let st = rustix::fs::statx(&dir, c"", AtFlags::EMPTY_PATH, what)?;
    let fs = rustix::fs::fstatvfs(&dir)?;
    let there = st.stx_attributes.contains(StatxAttributes::MOUNT_ROOT)
        && fsid(uuid, subvolume) == Some(fs.f_fsid);
    let read_only = fs.f_flag.contains(StatVfsMountFlags::RDONLY);
    Ok(there.then_some((st.stx_mnt_id, read_only)))
}

fn parse(table: &str, path: &str) -> Vec<Mount> {
    let mount = |line: &str| {
        let (mount, fs) = line.split_once(" - ")?;
        let mut mount = mount.split(' ').skip(4);
        if mount.next()? != path {
            return None;
        }
        let mut fs = fs.split(' ');
        let btrfs = fs.next()? == "btrfs";
        let of_mount = mount.next()?.split(',');
        let of_fs = fs.nth(1)?.split(',');
        Some(Mount {
            subvolume: { of_fs.clone() }
                .find_map(|o| o.strip_prefix("subvolid="))
                .filter(|_| btrfs)
                .and_then(|id| id.parse().ok()),
            read_only: { of_mount }.chain(of_fs).any(|o| o == "ro"),
        })
    };
    table.lines().filter_map(mount).collect()
}

/// Whether this path is in that subvolume of that file system. Unlike the
/// Btrfs query for the ID, this doesn't wait for writes to a slow disk.
pub(crate) fn is(path: &str, uuid: &str, subvolume: u64) -> Result<bool> {
    let id = rustix::fs::statvfs(path)?.f_fsid;
    Ok(fsid(uuid, subvolume) == Some(id))
}

/// The ID that `statfs` has for a subvolume. The kernel folds the file system's
/// ID into 64 bits and mixes in the subvolume's.
fn fsid(uuid: &str, subvolume: u64) -> Option<u64> {
    let id = u128::from_str_radix(&uuid.replace('-', ""), 16).ok()?;
    let folded = (id >> 64) as u64 ^ id as u64;
    Some((folded ^ subvolume).rotate_left(32))
}

/// Whether the kernel has this file system open, wherever it is mounted.
pub(crate) fn in_use(uuid: &str) -> Result<bool> {
    std::path::Path::new("/sys/fs/btrfs")
        .join(uuid)
        .try_exists()
}

#[test]
fn a_mount_is_known_without_asking_its_disks() {
    let table = "\
407 53 0:97 / /run/pools/a rw,relatime shared:4 - btrfs /dev/dm-46 rw,subvolid=5,subvol=/
521 53 0:99 / /run/pools/p rw,relatime shared:5 - btrfs /dev/md124 ro,subvolid=256,subvol=/f
522 53 0:98 / /run/pools/x rw,relatime - ext4 /dev/sda1 rw,subvolid=5
523 53 0:97 / /run/pools/a ro,relatime - btrfs /dev/dm-46 rw,subvolid=5,subvol=/
";
    let mount = |subvolume, read_only| Mount {
        subvolume,
        read_only,
    };
    let top = Some(5);
    assert_eq!(
        parse(table, "/run/pools/a"),
        [mount(top, false), mount(top, true)]
    );
    assert_eq!(parse(table, "/run/pools/p"), [mount(Some(256), true)]);
    assert_eq!(parse(table, "/run/pools/x"), [mount(None, false)]);
    assert_eq!(parse(table, "/run/pools"), []);
    let id = "01234567-89ab-cdef-0011-223344556677";
    assert_eq!(fsid(id, 5), Some(0xcdfe_ab9d_0132_6754));
    assert_eq!(fsid(id, 256), Some(0xcdfe_aa98_0132_6754));
    assert_eq!(fsid("", 5), None);
}
