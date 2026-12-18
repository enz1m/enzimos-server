//! Erasing one whole disk the owner chose, and nothing else.
//!
//! Pools never erase disks they let go of: a destroyed pool, a removed
//! cache or a replaced member leaves its disk as it was, with its old data,
//! until the owner erases it here. The same erase prepares every disk a pool
//! or array is about to take.
//!
//! The disk is opened by its stable path (WWN or serial) with an exclusive
//! claim, so the kernel refuses the claim while anything holds the disk or
//! any partition on it, and refuses new mounts and claims of its partitions
//! while it is held. What the claimed device is (id, model, serial, size) is
//! read back from the claim and must be the disk the owner confirmed. Every
//! signature area of the disk and of each partition is zeroed through the
//! claim, the kernel rereads the now empty table through it, and the disk
//! must then show no partitions and no signature. A failure is reported as
//! it happens; nothing is retried or replayed later.

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use enzimos_server_protocol::{DiskRole, StorageDisk};
use serde_json::{Value, json};

use super::inventory;
use super::pools::PlannedDisk;
use super::state::StateFiles;
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

const BY_ID: &str = "/dev/disk/by-id/";
const MIB: u64 = 1 << 20;
/// Partition tables, file system and RAID superblocks and ZFS labels sit
/// within the first and last few MiB of a device.
const EDGE: u64 = 4 * MIB;
/// btrfs keeps superblock copies at 64 MiB and 256 GiB.
const COPIES: [u64; 2] = [64 * MIB, 256 << 30];
const COPY_SIZE: u64 = 4096;

/// The byte ranges `(offset, length)` holding signatures in a device of
/// `len` bytes starting at `start`.
pub fn signature_ranges(start: u64, len: u64) -> Vec<(u64, u64)> {
    let mut out = vec![(start, len.min(EDGE))];
    if len > EDGE {
        let tail = (len - EDGE).max(EDGE);
        out.push((start + tail, len - tail));
    }
    for copy in COPIES {
        if copy + COPY_SIZE <= len {
            out.push((start + copy, COPY_SIZE));
        }
    }
    out
}

/// A partition the kernel lists on the claimed disk, in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    pub start: u64,
    pub size: u64,
}

/// Every range to zero on a disk of `size` bytes with these partitions;
/// refuses partitions that don't fit on the disk.
pub fn erase_ranges(size: u64, parts: &[Partition]) -> Result<Vec<(u64, u64)>, Refusal> {
    let mut out = signature_ranges(0, size);
    for p in parts {
        if p.size == 0 || p.start.checked_add(p.size).is_none_or(|end| end > size) {
            return Err(Refusal(
                "disk-busy",
                format!("{} doesn't fit on its disk as the kernel lists it", p.name),
            ));
        }
        out.extend(signature_ranges(p.start, p.size));
    }
    Ok(out)
}

/// Why the claimed device isn't the confirmed disk, if it isn't.
pub fn identity_mismatch(confirmed: &PlannedDisk, found: &PlannedDisk) -> Option<String> {
    let same = confirmed.id == found.id
        && confirmed.model.trim() == found.model.trim()
        && confirmed.serial.trim() == found.serial.trim()
        && confirmed.size_bytes == found.size_bytes;
    (!same).then(|| {
        format!(
            "{} is now {} {} ({} bytes), not the confirmed {} {} ({} bytes)",
            confirmed.by_id,
            found.model,
            found.serial,
            found.size_bytes,
            confirmed.model,
            confirmed.serial,
            confirmed.size_bytes
        )
    })
}

/// The confirmed disk's stable path: a whole disk under `/dev/disk/by-id`
/// named by its WWN or with a serial.
fn stable_path(disk: &PlannedDisk) -> Result<&str, Refusal> {
    let link = disk
        .by_id
        .strip_prefix(BY_ID)
        .filter(|l| !l.is_empty() && !l.contains('/') && !l.contains("-part"));
    match link {
        Some(l) if l.starts_with("wwn-") || !disk.serial.trim().is_empty() => Ok(&disk.by_id),
        _ => Err(Refusal(
            "disk-no-identity",
            format!(
                "{} has no stable WWN or serial path, so it can't be erased safely",
                disk.by_id
            ),
        )),
    }
}

/// The confirmed disk, claimed exclusively.
struct Held {
    file: File,
    /// Its kernel name (`sdb`).
    name: String,
    /// Its sysfs directory.
    sys: PathBuf,
    /// Its device number.
    rdev: u64,
    size: u64,
}

impl Held {
    /// A path other programs can open that is the claimed device itself.
    fn fd_path(&self) -> String {
        format!("/proc/{}/fd/{}", std::process::id(), self.file.as_raw_fd())
    }

    /// The device's path by its number, for programs that only accept a
    /// device node.
    fn number_path(&self) -> Result<String, Refusal> {
        let path = format!(
            "/dev/block/{}:{}",
            libc::major(self.rdev),
            libc::minor(self.rdev)
        );
        match std::fs::metadata(&path) {
            Ok(m) if m.file_type().is_block_device() && m.rdev() == self.rdev => Ok(path),
            _ => Err(Refusal("plan-stale", format!("{path} isn't {}", self.name))),
        }
    }
}

fn io(what: &str) -> impl Fn(std::io::Error) -> Refusal + '_ {
    move |e| Refusal("command-failed", format!("{what}: {e}"))
}

fn claim(disk: &PlannedDisk) -> Result<Held, Refusal> {
    let path = stable_path(disk)?;
    super::burnin::guard([(disk.id.as_str(), path)])?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::EBUSY) => Refusal(
                "disk-busy",
                format!(
                    "{} {} is in use: it or one of its partitions is mounted or held",
                    disk.model, disk.serial
                ),
            ),
            Some(libc::ENOENT) => Refusal("plan-stale", format!("{path} is gone")),
            _ => Refusal("command-failed", format!("{path}: {e}")),
        })?;
    let meta = file.metadata().map_err(io(path))?;
    if !meta.file_type().is_block_device() {
        return Err(Refusal("disk-not-found", format!("{path} is not a disk")));
    }
    let rdev = meta.rdev();
    let sys = std::fs::canonicalize(format!(
        "/sys/dev/block/{}:{}",
        libc::major(rdev),
        libc::minor(rdev)
    ))
    .map_err(io(path))?;
    if sys.join("partition").exists() {
        return Err(Refusal(
            "disk-no-identity",
            format!("{path} is a partition, not a whole disk"),
        ));
    }
    let name = sys
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Refusal("command-failed", format!("{path} has no kernel name")))?;
    // The stable path must still name the claimed device.
    if std::fs::metadata(path).map(|m| m.rdev()).ok() != Some(rdev) {
        return Err(Refusal(
            "plan-stale",
            format!("{path} moved to another disk"),
        ));
    }
    let size = (&file).seek(SeekFrom::End(0)).map_err(io(path))?;
    let held = Held {
        file,
        name,
        sys,
        rdev,
        size,
    };
    let found = claimed_identity(&held, disk)?;
    if let Some(why) = identity_mismatch(disk, &found) {
        return Err(Refusal("plan-stale", why));
    }
    if found.size_bytes != held.size {
        return Err(Refusal(
            "plan-stale",
            format!("{path} reports two different sizes"),
        ));
    }
    Ok(held)
}

/// The claimed device's id, model, serial and size, read the way the disk
/// inventory reads them but from the claim itself.
fn claimed_identity(held: &Held, disk: &PlannedDisk) -> Result<PlannedDisk, Refusal> {
    let out = super::run(
        "lsblk-failed",
        "lsblk",
        &[
            "--json",
            "--bytes",
            "--nodeps",
            "--output",
            "NAME,SIZE,MODEL,SERIAL,WWN,ROTA,TRAN",
            &held.number_path()?,
        ],
    )?;
    let listing: Value =
        serde_json::from_str(&out).map_err(|e| Refusal("lsblk-failed", e.to_string()))?;
    let [entry] = listing["blockdevices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err(Refusal(
            "lsblk-failed",
            format!("{} isn't listed", held.name),
        ));
    };
    if entry["name"].as_str() != Some(held.name.as_str()) {
        return Err(Refusal(
            "plan-stale",
            format!("{} is listed as another device", held.name),
        ));
    }
    let smart = crate::query::smart_report(&held.name, entry["rota"].as_bool().unwrap_or(false));
    let found = crate::query::disk(entry, &smart);
    Ok(PlannedDisk {
        id: found.id,
        by_id: disk.by_id.clone(),
        model: found.model,
        serial: found.serial,
        size_bytes: found.size_bytes,
    })
}

fn sysfs_number(path: &Path) -> Result<u64, Refusal> {
    std::fs::read_to_string(path)
        .map_err(io(&path.to_string_lossy()))?
        .trim()
        .parse()
        .map_err(|e| Refusal("command-failed", format!("{}: {e}", path.display())))
}

/// The partitions the kernel lists on the disk now, in bytes.
fn partitions(sys: &Path) -> Result<Vec<Partition>, Refusal> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(sys).map_err(io(&sys.to_string_lossy()))? {
        let dir = entry.map_err(io(&sys.to_string_lossy()))?.path();
        if !dir.join("partition").exists() {
            continue;
        }
        out.push(Partition {
            name: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            start: sysfs_number(&dir.join("start"))? * 512,
            size: sysfs_number(&dir.join("size"))? * 512,
        });
    }
    out.sort_by_key(|p| p.start);
    Ok(out)
}

fn busy(why: String) -> Refusal {
    Refusal("disk-busy", why)
}

/// The mount points in `/proc/self/mountinfo` text whose source device is
/// one of `names`.
pub fn mounted_from(mountinfo: &str, names: &[String]) -> Vec<String> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (head, tail) = line.split_once(" - ")?;
            let point = head.split(' ').nth(4)?;
            let source = tail.split(' ').nth(1).filter(|s| s.starts_with("/dev/"))?;
            let real = std::fs::canonicalize(source).ok()?;
            let name = real.file_name()?.to_string_lossy().into_owned();
            names.contains(&name).then(|| point.to_owned())
        })
        .collect()
}

/// `(pool, device name)` of every device `zpool status -P -L` lists.
pub fn zpool_devices(status: &str) -> Vec<(String, String)> {
    let mut pool = String::new();
    let mut out = Vec::new();
    for line in status.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("pool:") {
            pool = name.trim().to_owned();
        } else if let Some(path) = trimmed
            .split_whitespace()
            .next()
            .filter(|t| t.starts_with('/'))
        {
            let real = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
            if let Some(name) = real.file_name() {
                out.push((pool.clone(), name.to_string_lossy().into_owned()));
            }
        }
    }
    out
}

/// Refuses a disk that anything still uses, failing closed when that can't
/// be read: a holder (device mapper, RAID), a mount, a mounted btrfs file
/// system or swap on it or a partition, or a member of an imported ZFS pool.
fn refuse_in_use(held: &Held, parts: &[Partition]) -> Result<(), Refusal> {
    let names: Vec<String> = std::iter::once(held.name.clone())
        .chain(parts.iter().map(|p| p.name.clone()))
        .collect();
    for name in &names {
        let dir = if *name == held.name {
            held.sys.join("holders")
        } else {
            held.sys.join(name).join("holders")
        };
        let holder = std::fs::read_dir(&dir)
            .map_err(io(&dir.to_string_lossy()))?
            .next()
            .transpose()
            .map_err(io(&dir.to_string_lossy()))?;
        if let Some(h) = holder {
            return Err(busy(format!(
                "{name} is held by {}",
                h.file_name().to_string_lossy()
            )));
        }
    }
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").map_err(io("mounts"))?;
    if let Some(point) = mounted_from(&mountinfo, &names).first() {
        return Err(busy(format!("{} is mounted at {point}", held.name)));
    }
    match std::fs::read_dir("/sys/fs/btrfs") {
        Ok(dirs) => {
            for fs in dirs {
                let devices = fs.map_err(io("btrfs"))?.path().join("devices");
                let Ok(list) = std::fs::read_dir(&devices) else {
                    continue;
                };
                for d in list {
                    let d = d
                        .map_err(io("btrfs"))?
                        .file_name()
                        .to_string_lossy()
                        .into_owned();
                    if names.contains(&d) {
                        return Err(busy(format!("{d} is part of a mounted btrfs pool")));
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io("btrfs")(e)),
    }
    let swaps = std::fs::read_to_string("/proc/swaps").map_err(io("swap"))?;
    for line in swaps.lines().skip(1) {
        let source = line.split_whitespace().next().unwrap_or_default();
        if let Ok(real) = std::fs::canonicalize(source)
            && real
                .file_name()
                .is_some_and(|n| names.contains(&n.to_string_lossy().into_owned()))
        {
            return Err(busy(format!("{} is used for swap", held.name)));
        }
    }
    let out = Command::new("zpool")
        .args(["status", "-P", "-L"])
        .output()
        .map_err(|e| busy(format!("can't tell whether ZFS uses {}: {e}", held.name)))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && !errors.contains("no pools available") {
        return Err(busy(format!(
            "can't tell whether ZFS uses {}: {}",
            held.name,
            errors.trim()
        )));
    }
    if let Some((pool, name)) = zpool_devices(&text)
        .into_iter()
        .find(|(_, n)| names.contains(n))
    {
        return Err(busy(format!("{name} is part of the ZFS pool {pool}")));
    }
    Ok(())
}

fn zero(file: &File, ranges: &[(u64, u64)]) -> Result<(), Refusal> {
    let zeros = vec![0u8; MIB as usize];
    for &(offset, len) in ranges {
        let mut done = 0;
        while done < len {
            let n = (len - done).min(MIB) as usize;
            file.write_all_at(&zeros[..n], offset + done).map_err(|e| {
                Refusal("erase-failed", format!("writing at {}: {e}", offset + done))
            })?;
            done += n as u64;
        }
    }
    file.sync_all()
        .map_err(|e| Refusal("erase-failed", format!("flushing: {e}")))
}

/// BLKRRPART through the claim: the kernel rereads the partition table of
/// a disk this descriptor holds exclusively, and refuses while any
/// partition on it is open.
#[allow(unsafe_code)]
fn reread_partitions(file: &File) -> std::io::Result<()> {
    const BLKRRPART: u32 = 0x125f;
    // SAFETY: BLKRRPART takes no argument and the descriptor is an open
    // block device that outlives the call.
    let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKRRPART as _) };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Erases the confirmed disk; see the module documentation.
pub fn erase(disk: &PlannedDisk) -> Result<(), Refusal> {
    let held = claim(disk)?;
    let parts = partitions(&held.sys)?;
    refuse_in_use(&held, &parts)?;
    let ranges = erase_ranges(held.size, &parts)?;
    zero(&held.file, &ranges)?;
    // Something that briefly opens a partition (udev probing it) makes the
    // kernel refuse the reread until it lets go.
    let mut reread = reread_partitions(&held.file);
    for _ in 0..40 {
        match &reread {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                std::thread::sleep(std::time::Duration::from_millis(250));
                reread = reread_partitions(&held.file);
            }
            _ => break,
        }
    }
    reread.map_err(|e| {
        Refusal(
            "erase-incomplete",
            format!(
                "{} was erased, but the kernel couldn't reread it ({e}); restart the server before using it",
                held.name
            ),
        )
    })?;
    let left = partitions(&held.sys)?;
    if !left.is_empty() {
        return Err(Refusal(
            "erase-incomplete",
            format!(
                "{} was erased, but the kernel still lists {}",
                held.name,
                left.iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let probe = Command::new("blkid")
        .args(["-p", "-o", "export", &held.fd_path()])
        .output()
        .map_err(|e| Refusal("erase-incomplete", format!("checking {}: {e}", held.name)))?;
    // blkid exits 2 when it finds nothing.
    if probe.status.code() != Some(2) {
        return Err(Refusal(
            "erase-incomplete",
            format!(
                "{} still shows {}",
                held.name,
                String::from_utf8_lossy(&probe.stdout)
                    .trim()
                    .replace('\n', " ")
            ),
        ));
    }
    drop(held);
    let _ = super::try_run("udevadm", &["settle", "--timeout=10"]);
    Ok(())
}

/// The disk a `disk-erase` may erase: not the system's, not in a pool, not
/// being burned in, with a stable path.
fn erasable(inventory: &[StorageDisk], id: &str) -> Result<PlannedDisk, Refusal> {
    let disk = inventory
        .iter()
        .find(|d| d.disk.id == id)
        .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
    let name = format!("{} {}", disk.disk.model, disk.disk.serial);
    match &disk.role {
        DiskRole::System => {
            return Err(Refusal(
                "disk-in-use",
                format!("{name} holds the running system"),
            ));
        }
        DiskRole::Pool { pool } => {
            return Err(Refusal(
                "disk-in-use",
                format!("{name} is part of {pool}; take it out of the pool first"),
            ));
        }
        _ => {}
    }
    if super::burnin::running(id) {
        return Err(Refusal("disk-busy", format!("{name} is being burned in")));
    }
    let planned = PlannedDisk::of(disk);
    stable_path(&planned)?;
    Ok(planned)
}

/// `disk-erase`: `{disk}`. Erases one whole disk that holds old data, so
/// it can join a pool.
pub struct DiskErase {
    pub state: StateFiles,
}

impl Provider for DiskErase {
    fn name(&self) -> &'static str {
        "disk-erase"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = super::param_str(params, "disk")?;
        let inventory = inventory::gather(&self.state.durable())?;
        let disk = erasable(&inventory, id)?;
        let role = &inventory
            .iter()
            .find(|d| d.disk.id == id)
            .map(|d| d.role.clone());
        Ok(json!({
            "disk": id,
            "disks": [disk],
            "role": role,
            "erases": "disk",
            "stepIds": ["disk-erase"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let [confirmed]: [PlannedDisk; 1] =
                    serde_json::from_value(plan["disks"].clone())
                        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
                let inventory = inventory::gather(&state.durable())?;
                let now = erasable(&inventory, &confirmed.id)?;
                if let Some(why) = identity_mismatch(&confirmed, &now) {
                    return Err(Refusal("plan-stale", why));
                }
                if now.by_id != confirmed.by_id {
                    return Err(Refusal(
                        "plan-stale",
                        format!("{} has another path now", confirmed.id),
                    ));
                }
                progress("disk-erase");
                erase(&confirmed)?;
                Ok(json!({ "erased": confirmed.id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(id: &str, by_id: &str, serial: &str) -> PlannedDisk {
        PlannedDisk {
            id: id.into(),
            by_id: by_id.into(),
            model: "WDC WD40EFRX".into(),
            serial: serial.into(),
            size_bytes: 4_000_787_030_016,
        }
    }

    #[test]
    fn every_signature_area_of_the_disk_and_its_partitions_is_zeroed() {
        let size = 300 << 30;
        let parts = [Partition {
            name: "sdb1".into(),
            start: MIB,
            size: 200 << 30,
        }];
        let ranges = erase_ranges(size, &parts).unwrap();
        assert!(ranges.contains(&(0, EDGE)));
        assert!(ranges.contains(&(size - EDGE, EDGE)));
        assert!(ranges.contains(&(64 * MIB, COPY_SIZE)));
        assert!(ranges.contains(&(256 << 30, COPY_SIZE)));
        assert!(ranges.contains(&(MIB, EDGE)));
        assert!(ranges.contains(&(MIB + (200 << 30) - EDGE, EDGE)));
        assert!(ranges.contains(&(MIB + 64 * MIB, COPY_SIZE)));
        assert!(ranges.iter().all(|&(o, l)| o + l <= size));
    }

    #[test]
    fn a_small_device_is_zeroed_once_without_overlap() {
        assert_eq!(signature_ranges(0, MIB), [(0, MIB)]);
        assert_eq!(signature_ranges(0, 6 * MIB), [(0, EDGE), (EDGE, 2 * MIB)]);
    }

    #[test]
    fn a_partition_past_the_end_of_the_disk_is_refused() {
        let parts = [Partition {
            name: "sdb1".into(),
            start: 10 * MIB,
            size: 100 * MIB,
        }];
        let refused = erase_ranges(50 * MIB, &parts).unwrap_err();
        assert!(refused.1.contains("doesn't fit"), "{}", refused.1);
    }

    #[test]
    fn another_disk_at_the_confirmed_path_is_refused() {
        let confirmed = disk("serial-A1", "/dev/disk/by-id/ata-WDC_A1", "A1");
        assert_eq!(identity_mismatch(&confirmed, &confirmed.clone()), None);
        let other = disk("serial-B2", "/dev/disk/by-id/ata-WDC_A1", "B2");
        let why = identity_mismatch(&confirmed, &other).unwrap();
        assert!(why.contains("not the confirmed"), "{why}");
        let bigger = PlannedDisk {
            size_bytes: confirmed.size_bytes + 512,
            ..confirmed.clone()
        };
        assert!(identity_mismatch(&confirmed, &bigger).is_some());
    }

    #[test]
    fn only_a_stable_whole_disk_path_is_accepted() {
        assert!(stable_path(&disk("serial-A1", "/dev/disk/by-id/ata-WDC_A1", "A1")).is_ok());
        assert!(stable_path(&disk("wwn-0x5", "/dev/disk/by-id/wwn-0x5", "")).is_ok());
        for path in [
            "/dev/sdb",
            "/dev/disk/by-id/ata-WDC_A1-part1",
            "/dev/disk/by-path/pci-0000:00:1f.2-ata-1",
            "/dev/disk/by-id/../../sdb",
        ] {
            let refused = stable_path(&disk("serial-A1", path, "A1")).unwrap_err();
            assert_eq!(refused.0, "disk-no-identity", "{path}");
        }
        let refused = stable_path(&disk("name-sdb", "/dev/disk/by-id/ata-WDC", "")).unwrap_err();
        assert_eq!(refused.0, "disk-no-identity");
    }

    #[test]
    fn a_mount_from_the_disk_or_a_partition_is_found() {
        let names = vec!["null".to_owned()];
        let info = "36 35 98:0 / /mnt/a rw,noatime master:1 - ext4 /dev/null rw\n\
                    37 35 98:1 / /srv rw - btrfs /dev/zero rw\n\
                    38 35 0:40 / /null rw - tmpfs null rw\n";
        assert_eq!(mounted_from(info, &names), ["/mnt/a"]);
        assert!(mounted_from(info, &["sdz".to_owned()]).is_empty());
    }

    #[test]
    fn imported_pool_members_are_listed_by_pool() {
        let status = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME        STATE\n\ttank        ONLINE\n\t  mirror-0  ONLINE\n\t    /dev/sdz1  ONLINE\n\t    /dev/sdy1  ONLINE\n\tcache\n\t  /dev/nvme9n1  ONLINE\n\n  pool: fast\nconfig:\n\t/dev/sdx  ONLINE\n";
        assert_eq!(
            zpool_devices(status),
            [
                ("tank".to_owned(), "sdz1".to_owned()),
                ("tank".to_owned(), "sdy1".to_owned()),
                ("tank".to_owned(), "nvme9n1".to_owned()),
                ("fast".to_owned(), "sdx".to_owned()),
            ]
        );
    }
}
