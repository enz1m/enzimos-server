//! The disk an installation is about: what was on it when it was reviewed, and the open device
//! that every command writes to.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use enzimos_server_protocol::StorageDisk;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
        Self {
            disk,
            mounted,
            sequence,
            seen: seen.iter().take(16).map(|b| format!("{b:02x}")).collect(),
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
