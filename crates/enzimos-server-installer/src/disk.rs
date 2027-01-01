//! The disk an installation is about: what was on it when it was reviewed, and the open device
//! that every command writes to.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use enzimos_server_protocol::{DiskRole, StorageDisk};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::plan::SERVER;

/// A disk as the installer found it.
#[derive(Debug, Clone)]
pub struct Found {
    pub disk: StorageDisk,
    /// Something on it is mounted.
    pub mounted: bool,
    /// The kernel's number for this connection of the disk. A disk that is connected again, or
    /// another one in its place, gets a new one.
    pub sequence: String,
    /// Changes with the disk, its size, its serial number and what it holds.
    pub seen: String,
    /// The pools and RAIDs on it that have other disks too.
    pub pools: Vec<String>,
    /// It holds encrypted data, which may belong to a pool with other disks.
    pub locked: bool,
}

impl Found {
    /// `block` is the disk's entry from `lsblk`.
    pub fn new(disk: StorageDisk, mounted: bool, block: &Value) -> Self {
        let name = &disk.disk.name;
        let sequence = sequence(&Path::new("/sys/block").join(name)).unwrap_or_default();
        let seen = json!([
            sequence,
            disk.by_id,
            disk.disk.serial,
            disk.disk.size_bytes,
            disk.role,
            contents(block),
        ]);
        let seen = Sha256::digest(seen.to_string());
        let pools = with_partitions(block).filter_map(|b| {
            let text = |key: &str| b[key].as_str().unwrap_or_default();
            let device = format!("/dev/{}", text("name"));
            with_others(text("fstype"), text("uuid"), &device)
        });
        let pools = pools.collect();
        let server = matches!(&disk.role, DiskRole::PlainData { label, .. } if label == SERVER);
        let locked = !server && with_partitions(block).any(|b| b["fstype"] == "crypto_LUKS");
        Self {
            disk,
            mounted,
            sequence,
            seen: seen.iter().take(16).map(|b| format!("{b:02x}")).collect(),
            pools,
            locked,
        }
    }
}

fn with_partitions(block: &Value) -> impl Iterator<Item = &Value> {
    let children = block["children"].as_array().into_iter().flatten();
    std::iter::once(block).chain(children.filter(|c| c["type"] == "part"))
}

fn contents(block: &Value) -> Vec<Value> {
    with_partitions(block)
        .map(|b| {
            let keys = [
                "start", "size", "fstype", "uuid", "label", "ptuuid", "partuuid",
            ];
            keys.iter().map(|key| b[key].clone()).collect()
        })
        .collect()
}

/// The pool or RAID that `device` belongs to, if it has other disks. One that can't be read
/// counts as having some. `uuid` is the same on all its disks, except with LVM.
fn with_others(kind: &str, uuid: &str, device: &str) -> Option<String> {
    let output = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).arg(device).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        out.status.success().then_some(text)
    };
    let mut pool = if uuid.is_empty() { device } else { uuid }.to_owned();
    let shared = match kind {
        "btrfs" => btrfs_disks(device) != Some(1),
        "zfs_member" => !output("zdb", &["-l"]).is_some_and(|label| zfs_alone(&label)),
        "LVM2_member" => {
            let group = output("pvs", &["--noheadings", "-o", "pv_count,vg_uuid"]);
            let mut group = group.as_deref().unwrap_or_default().split_whitespace();
            let disks = group.next();
            pool = group.next().map_or(pool, str::to_owned);
            !matches!(disks, Some("0" | "1"))
        }
        kind => kind.ends_with("_raid_member"),
    };
    shared.then_some(pool)
}

fn btrfs_disks(device: &str) -> Option<u64> {
    const SUPERBLOCK: u64 = 64 * 1024;
    let mut block = [0; 0x90];
    File::open(device)
        .and_then(|file| file.read_exact_at(&mut block, SUPERBLOCK))
        .ok()?;
    (&block[0x40..0x48] == b"_BHRfS_M")
        .then(|| u64::from_le_bytes(std::array::from_fn(|i| block[0x88 + i])))
}

/// A pool of one disk has one top-level device, and that isn't a mirror or RAID-Z group.
fn zfs_alone(label: &str) -> bool {
    let mut lines = label.lines().map(str::trim);
    lines.clone().any(|l| l == "vdev_children: 1") && !lines.any(|l| l.starts_with("children["))
}

fn sequence(sys: &Path) -> Result<String, String> {
    let path = sys.join("diskseq");
    std::fs::read_to_string(&path)
        .map(|text| text.trim().to_owned())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// An open disk or partition. The kernel doesn't give its device number to another disk while it
/// is open, so a command that opens [`Held::path`] reaches this device or none.
pub struct Held {
    file: File,
    pub sequence: String,
}

impl Held {
    fn open(path: &str) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
        let is_block = file
            .metadata()
            .is_ok_and(|m| m.file_type().is_block_device());
        if !is_block {
            return Err(format!("{path} is not a disk"));
        }
        let mut held = Self {
            file,
            sequence: String::new(),
        };
        held.sequence = sequence(&held.whole()?)?;
        Ok(held)
    }

    pub fn disk(by_id: &str) -> Result<Self, String> {
        let held = Self::open(by_id)?;
        if held.sys()? != held.whole()? {
            return Err(format!("{by_id} is a partition"));
        }
        Ok(held)
    }

    fn sys(&self) -> Result<PathBuf, String> {
        let number = self.file.metadata().map_err(|e| e.to_string())?.rdev();
        let (major, minor) = (rustix::fs::major(number), rustix::fs::minor(number));
        std::fs::canonicalize(format!("/sys/dev/block/{major}:{minor}"))
            .map_err(|_| "the disk was disconnected".into())
    }

    /// The whole disk's directory, for a partition too.
    fn whole(&self) -> Result<PathBuf, String> {
        let sys = self.sys()?;
        match sys.parent() {
            Some(disk) if sys.join("partition").exists() => Ok(disk.to_owned()),
            _ => Ok(sys),
        }
    }

    pub fn name(&self) -> Result<String, String> {
        let sys = self.sys()?;
        let name = sys.file_name().ok_or("the disk has no name")?;
        Ok(name.to_string_lossy().into_owned())
    }

    /// What a command has to open to reach this device.
    pub fn path(&self) -> Result<String, String> {
        if sequence(&self.whole()?)? != self.sequence {
            return Err("another disk took the place of the chosen one".into());
        }
        let (pid, fd) = (std::process::id(), self.file.as_raw_fd());
        Ok(format!("/proc/{pid}/fd/{fd}"))
    }

    pub fn partition(&self, number: u32) -> Result<Self, String> {
        let sys = self.whole()?;
        let has_number = |dir: &PathBuf| {
            std::fs::read_to_string(dir.join("partition"))
                .is_ok_and(|n| n.trim() == number.to_string())
        };
        let dir = std::fs::read_dir(&sys)
            .map_err(|e| e.to_string())?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(has_number)
            .ok_or_else(|| format!("the disk has no partition {number}"))?;
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let partition = Self::open(&format!("/dev/{name}"))?;
        if partition.sequence != self.sequence || partition.sys()? != dir {
            return Err("another disk took the place of the chosen one".into());
        }
        Ok(partition)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zfs_disk_stands_alone_only_without_other_members() {
        let single = "    vdev_children: 1\n    vdev_tree:\n        type: 'disk'\n        id: 0\n";
        assert!(zfs_alone(single));
        let mirror = "    vdev_children: 1\n    vdev_tree:\n        type: 'mirror'\n        children[0]:\n            type: 'disk'\n";
        assert!(!zfs_alone(mirror));
        assert!(!zfs_alone(&single.replace(": 1", ": 2")));
        assert!(!zfs_alone("failed to unpack label 0\n"));
    }
}
