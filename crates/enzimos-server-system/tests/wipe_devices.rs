//! Clearing released disks on real block devices: loop devices with their
//! partitions, ZFS and btrfs made by their own tools. Needs root, ZFS and
//! btrfs, so it runs only when asked (`--ignored`) on a machine made for it.

use std::path::{Path, PathBuf};
use std::process::Command;

use enzimos_server_system::storage::layout::member_roles;
use enzimos_server_system::storage::wipe::{self, Owner, Scope};

fn sh(args: &[&str]) -> String {
    let out = Command::new(args[0])
        .args(&args[1..])
        .output()
        .expect(args[0]);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn quiet(args: &[&str]) -> bool {
    Command::new(args[0])
        .args(&args[1..])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A loop device over a new file, with its partitions visible.
struct Disk {
    dev: String,
    _file: PathBuf,
}

impl Disk {
    fn new(dir: &Path, name: &str, mib: u64) -> Self {
        let file = dir.join(name);
        sh(&["truncate", "-s", &format!("{mib}M"), file.to_str().unwrap()]);
        let dev = sh(&["losetup", "-P", "--show", "-f", file.to_str().unwrap()])
            .trim()
            .to_owned();
        Disk { dev, _file: file }
    }

    fn part(&self, n: u32) -> String {
        format!("{}p{n}", self.dev)
    }

    /// The partition table as sfdisk dumps it, or "" with none.
    fn table(&self) -> String {
        Command::new("sfdisk")
            .args(["-d", &self.dev])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    fn signature(&self, dev: &str) -> String {
        Command::new("blkid")
            .args(["-p", "-o", "value", "-s", "TYPE", dev])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    }

    fn settle(&self) {
        let _ = quiet(&["partx", "-u", &self.dev]);
        let _ = quiet(&["udevadm", "settle"]);
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = quiet(&["losetup", "-d", &self.dev]);
    }
}

fn devices_of(pool: &str) -> Vec<(String, String)> {
    member_roles(&sh(&["zpool", "status", "-P", pool]))
        .into_iter()
        .map(|(role, path)| {
            let real = std::fs::canonicalize(&path).unwrap();
            (role, real.to_string_lossy().into_owned())
        })
        .collect()
}

fn guid(pool: &str) -> String {
    sh(&["zpool", "get", "-H", "-o", "value", "guid", pool])
        .trim()
        .to_owned()
}

fn read_at(dev: &str, offset: u64, len: usize) -> Vec<u8> {
    use std::os::unix::fs::FileExt;
    let f = std::fs::File::open(dev).unwrap();
    let mut buf = vec![0; len];
    f.read_exact_at(&mut buf, offset).unwrap();
    buf
}

fn workdir() -> tempfile::TempDir {
    tempfile::tempdir_in("/var/tmp").unwrap()
}

#[test]
#[ignore]
fn removing_one_of_two_caches_clears_only_that_disk() {
    let dir = workdir();
    let data = Disk::new(dir.path(), "data", 512);
    let c1 = Disk::new(dir.path(), "c1", 256);
    let c2 = Disk::new(dir.path(), "c2", 256);
    sh(&[
        "zpool", "create", "-f", "t1", &data.dev, "cache", &c1.dev, &c2.dev,
    ]);
    c1.settle();
    let members = devices_of("t1");
    let (departing, survivors): (Vec<_>, Vec<_>) = members
        .iter()
        .map(|(_, d)| d.clone())
        .partition(|d| d.starts_with(&c1.dev));
    let whole = wipe::whole_disk_leaves(&departing);
    assert_eq!(whole, departing, "ZFS was given the whole disk");
    let id = guid("t1");
    let owner = Owner {
        departing: &departing,
        survivors: &survivors,
        fstype: "zfs_member",
        id: &id,
        mount: None,
        unlabelled: &departing,
        whole_disk: &whole,
    };
    let scope = wipe::scope_of(&c1.dev, &owner).unwrap();
    assert!(scope.whole);
    // Before ZFS lets go the claim is refused and nothing is written.
    let before = c1.table();
    assert!(wipe::wipe_claimed(&scope, || wipe::live_zfs_members("t1")).is_err());
    assert_eq!(c1.table(), before);
    sh(&["zpool", "remove", "t1", &departing[0]]);
    wipe::wipe_claimed(&scope, || wipe::live_zfs_members("t1")).unwrap();
    c1.settle();
    assert_eq!(c1.table(), "", "the released cache's table is gone");
    assert_eq!(c1.signature(&c1.dev), "");
    // The other cache is still the pool's, table and all.
    assert!(
        devices_of("t1")
            .iter()
            .any(|(r, d)| r == "cache" && d.starts_with(&c2.dev))
    );
    assert!(c2.table().contains("label: gpt"));
    sh(&["zpool", "destroy", "t1"]);
}

#[test]
#[ignore]
fn destroying_a_whole_disk_pool_clears_its_disks() {
    let dir = workdir();
    let a = Disk::new(dir.path(), "a", 512);
    sh(&["zpool", "create", "-f", "t2", &a.dev]);
    a.settle();
    let members: Vec<String> = devices_of("t2").into_iter().map(|(_, d)| d).collect();
    let whole = wipe::whole_disk_leaves(&members);
    let id = guid("t2");
    let owner = Owner {
        departing: &members,
        survivors: &[],
        fstype: "zfs_member",
        id: &id,
        mount: None,
        unlabelled: &[],
        whole_disk: &whole,
    };
    let scope = wipe::scope_of(&a.dev, &owner).unwrap();
    assert_eq!(scope.devices.len(), 3, "the disk, its data and its reserve");
    sh(&["zpool", "destroy", "t2"]);
    wipe::wipe_claimed(&scope, || wipe::live_zfs_members("t2")).unwrap();
    a.settle();
    assert_eq!(a.table(), "");
    assert_eq!(a.signature(&a.dev), "");
}

#[test]
#[ignore]
fn a_raw_partition_9_beside_a_partition_pool_is_left_alone() {
    let dir = workdir();
    let d = Disk::new(dir.path(), "r9", 512);
    // ZFS on partition 1 only, and someone's partition 9 with the reserve's
    // type and size holding raw data.
    let layout = format!(
        "label: gpt\n1 : start=2048, size=409600, type={}\n9 : start=411648, size=16384, type={}\n",
        wipe::ZFS_DATA_TYPE,
        wipe::ZFS_RESERVED_TYPE
    );
    let mut child = Command::new("sfdisk")
        .arg(&d.dev)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), layout.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    d.settle();
    let sentinel = b"someone's data, not ZFS's";
    {
        use std::os::unix::fs::FileExt;
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(d.part(9))
            .unwrap();
        f.write_all_at(sentinel, 4096).unwrap();
        f.sync_all().unwrap();
    }
    sh(&["zpool", "create", "-f", "t3", &d.part(1)]);
    let members: Vec<String> = devices_of("t3").into_iter().map(|(_, m)| m).collect();
    let whole = wipe::whole_disk_leaves(&members);
    assert!(whole.is_empty(), "ZFS was given a partition, not the disk");
    let id = guid("t3");
    let owner = Owner {
        departing: &members,
        survivors: &[],
        fstype: "zfs_member",
        id: &id,
        mount: None,
        unlabelled: &[],
        whole_disk: &whole,
    };
    let table = d.table();
    let refused = wipe::scope_of(&d.dev, &owner).unwrap_err();
    assert!(refused.1.contains(&d.part(9)), "{}", refused.1);
    assert_eq!(d.table(), table);
    assert_eq!(read_at(&d.part(9), 4096, sentinel.len()), sentinel);
    sh(&["zpool", "destroy", "t3"]);
}

#[test]
#[ignore]
fn a_busy_sibling_keeps_the_whole_disk() {
    let dir = workdir();
    let d = Disk::new(dir.path(), "busy", 512);
    let layout = format!(
        "label: gpt\n1 : start=2048, size=409600, type={}\n2 : start=411648, size=409600, type=0fc63daf-8483-4772-8e79-3d69d8477de4\n",
        wipe::ZFS_DATA_TYPE
    );
    let mut child = Command::new("sfdisk")
        .arg(&d.dev)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), layout.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    d.settle();
    sh(&["mkfs.ext4", "-q", &d.part(2)]);
    let mnt = dir.path().join("mnt");
    std::fs::create_dir(&mnt).unwrap();
    sh(&["mount", &d.part(2), mnt.to_str().unwrap()]);
    std::fs::write(mnt.join("sentinel"), "kept").unwrap();
    sh(&["zpool", "create", "-f", "t4", &d.part(1)]);
    let members: Vec<String> = devices_of("t4").into_iter().map(|(_, m)| m).collect();
    let id = guid("t4");
    let owner = Owner {
        departing: &members,
        survivors: &[],
        fstype: "zfs_member",
        id: &id,
        mount: None,
        unlabelled: &[],
        whole_disk: &[],
    };
    let table = d.table();
    assert!(wipe::scope_of(&d.dev, &owner).is_err());
    // Even a scope that somehow allowed it meets the claim: a mounted
    // partition keeps the whole disk from being claimed.
    let forced = Scope {
        by_id: d.dev.clone(),
        disk: d.dev.clone(),
        devices: Vec::new(),
        whole: true,
    };
    sh(&["zpool", "destroy", "t4"]);
    let refused = wipe::wipe_claimed(&forced, || Ok(Vec::new())).unwrap_err();
    assert!(refused.1.contains("in use"), "{}", refused.1);
    assert_eq!(d.table(), table);
    assert_eq!(
        std::fs::read_to_string(mnt.join("sentinel")).unwrap(),
        "kept"
    );
    sh(&["umount", mnt.to_str().unwrap()]);
}

#[test]
#[ignore]
fn a_btrfs_pool_is_cleared_once_unmounted_and_not_while_remounted() {
    let dir = workdir();
    let d = Disk::new(dir.path(), "bt", 512);
    sh(&["mkfs.btrfs", "-q", "-f", &d.dev]);
    d.settle();
    let uuid = sh(&["blkid", "-p", "-o", "value", "-s", "UUID", &d.dev])
        .trim()
        .to_owned();
    let mnt = dir.path().join("fast");
    std::fs::create_dir(&mnt).unwrap();
    sh(&["mount", &d.dev, mnt.to_str().unwrap()]);
    let devices = vec![d.dev.clone()];
    let owner = Owner {
        departing: &devices,
        survivors: &[],
        fstype: "btrfs",
        id: &uuid,
        mount: Some(mnt.to_str().unwrap()),
        unlabelled: &[],
        whole_disk: &[],
    };
    // Mounted at its own folder before the deletion: in scope.
    let scope = wipe::scope_of(&d.dev, &owner).unwrap();
    // Mounted again by someone else at the wipe: refused, untouched.
    let refused = wipe::wipe_claimed(&scope, || Ok(Vec::new())).unwrap_err();
    assert!(refused.1.contains("in use"), "{}", refused.1);
    assert_eq!(d.signature(&d.dev), "btrfs");
    // Unmounted, its superblock is no use of the disk: cleared.
    sh(&["umount", mnt.to_str().unwrap()]);
    wipe::wipe_claimed(&scope, || Ok(Vec::new())).unwrap();
    assert_eq!(d.signature(&d.dev), "");
}
