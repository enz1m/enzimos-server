//! Erasing one whole disk the owner chose, and nothing else.
//!
//! Pools never erase disks they let go of: a destroyed pool, a removed
//! cache or a replaced member leaves its disk as it was, with its old data,
//! until the owner erases it here. The same erase prepares every disk a pool
//! or array is about to take.
//!
//! The disk is opened by a stable path that names exactly one device (its
//! WWN, an NVMe namespace's own link, or a serial link) with an exclusive
//! claim, so the kernel refuses the claim while anything holds the disk or
//! any partition on it, and refuses new mounts and claims of its partitions
//! while it is held. Under the claim, what the device is (id, model, serial,
//! size) is read back from it and must be the disk the owner confirmed, no
//! other disk may share that identity, and what is on it must still be what
//! the owner reviewed. Anything that can't be read refuses. Every signature
//! area of the disk and of each partition is zeroed through the claim, the
//! kernel rereads the now empty table through it, and the disk must then
//! show no partitions and no signature. A failure is reported as it happens;
//! nothing is retried or replayed later.

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use enzimos_server_protocol::{DiskRole, StorageDisk};
use serde::{Deserialize, Serialize};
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
    /// Its device number.
    pub rdev: u64,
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

/// Whether a `/dev/disk/by-id` link name names one device: a WWN, an NVMe
/// namespace by its EUI or NGUID or with its namespace number, or another
/// transport's serial link. The NVMe compatibility link without a namespace
/// number can name any namespace of a controller, so it doesn't count.
pub fn stable_link(link: &str) -> bool {
    if link.is_empty() || link.contains('/') || link.contains("-part") {
        return false;
    }
    if ["wwn-", "nvme-eui.", "nvme-nvme."]
        .iter()
        .any(|p| link.starts_with(p))
    {
        return true;
    }
    if let Some(rest) = link.strip_prefix("nvme-") {
        return rest
            .rsplit_once('_')
            .is_some_and(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    }
    !["dm-", "md-", "lvm-"].iter().any(|p| link.starts_with(p))
}

/// The confirmed disk's stable path, see [`stable_link`].
pub(super) fn stable_path(disk: &PlannedDisk) -> Result<&str, Refusal> {
    let named = disk.by_id.strip_prefix(BY_ID).filter(|l| stable_link(l));
    match named {
        Some(l)
            if l.starts_with("wwn-")
                || l.starts_with("nvme-eui.")
                || l.starts_with("nvme-nvme.")
                || !disk.serial.trim().is_empty() =>
        {
            Ok(&disk.by_id)
        }
        _ => Err(Refusal(
            "disk-no-identity",
            format!(
                "{} has no path that names only this disk (a WWN, an NVMe namespace or a serial), so it can't be used safely",
                disk.by_id
            ),
        )),
    }
}

/// A shared identity, as the refusal words it.
pub fn shared_identity(disk: &StorageDisk) -> Refusal {
    Refusal(
        "disk-no-identity",
        format!(
            "{} {} shares its identity with another device, such as a second NVMe namespace without its own id or a second path to the same disk; it can't be used (multipath isn't supported)",
            disk.disk.model, disk.disk.serial
        ),
    )
}

fn number_path(rdev: u64) -> Result<String, Refusal> {
    let path = format!("/dev/block/{}:{}", libc::major(rdev), libc::minor(rdev));
    match std::fs::metadata(&path) {
        Ok(m) if m.file_type().is_block_device() && m.rdev() == rdev => Ok(path),
        _ => Err(Refusal(
            "plan-stale",
            format!("{path} isn't the expected device"),
        )),
    }
}

fn io(what: &str) -> impl Fn(std::io::Error) -> Refusal + '_ {
    move |e| Refusal("command-failed", format!("{what}: {e}"))
}

fn sysfs_dir(rdev: u64) -> Result<PathBuf, Refusal> {
    let link = format!("/sys/dev/block/{}:{}", libc::major(rdev), libc::minor(rdev));
    std::fs::canonicalize(&link).map_err(io(&link))
}

fn is_partition(sys: &Path) -> Result<bool, Refusal> {
    sys.join("partition")
        .try_exists()
        .map_err(io(&sys.to_string_lossy()))
}

fn sysfs_number(path: &Path) -> Result<u64, Refusal> {
    std::fs::read_to_string(path)
        .map_err(io(&path.to_string_lossy()))?
        .trim()
        .parse()
        .map_err(|e| Refusal("command-failed", format!("{}: {e}", path.display())))
}

fn sysfs_dev(path: &Path) -> Result<u64, Refusal> {
    let text = std::fs::read_to_string(path).map_err(io(&path.to_string_lossy()))?;
    let bad = || Refusal("command-failed", format!("{}: {text}", path.display()));
    let (major, minor) = text.trim().split_once(':').ok_or_else(bad)?;
    Ok(libc::makedev(
        major.parse().map_err(|_| bad())?,
        minor.parse().map_err(|_| bad())?,
    ))
}

/// The partitions the kernel lists on the disk now, in bytes.
fn partitions(sys: &Path) -> Result<Vec<Partition>, Refusal> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(sys).map_err(io(&sys.to_string_lossy()))? {
        let dir = entry.map_err(io(&sys.to_string_lossy()))?.path();
        if !dir.is_dir() || !is_partition(&dir)? {
            continue;
        }
        out.push(Partition {
            name: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            start: sysfs_number(&dir.join("start"))? * 512,
            size: sysfs_number(&dir.join("size"))? * 512,
            rdev: sysfs_dev(&dir.join("dev"))?,
        });
    }
    out.sort_by_key(|p| p.start);
    Ok(out)
}

/// One signature a probe found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Signature {
    pub offset: String,
    pub kind: String,
    pub uuid: String,
    pub label: String,
}

/// A partition and what is on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    pub start: u64,
    pub size: u64,
    pub signatures: Vec<Signature>,
}

/// What is on a disk: the signatures on the disk itself (a partition table,
/// a file system on the whole disk) and each partition with its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contents {
    pub signatures: Vec<Signature>,
    pub partitions: Vec<Region>,
}

/// The signatures in `blkid -p -o export` output: the file system or other
/// superblock, and the partition table.
pub fn parse_probe(export: &str) -> Vec<Signature> {
    let field = |key: &str| {
        export
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or_default()
            .to_owned()
    };
    let mut out = Vec::new();
    let kind = field("TYPE");
    if !kind.is_empty() {
        out.push(Signature {
            offset: field("SBMAGIC_OFFSET"),
            kind,
            uuid: field("UUID"),
            label: field("LABEL"),
        });
    }
    let table = field("PTTYPE");
    if !table.is_empty() {
        out.push(Signature {
            offset: String::new(),
            kind: format!("{table} partition table"),
            uuid: field("PTUUID"),
            label: String::new(),
        });
    }
    out
}

/// What a probe finds on one device. `blkid -p` exits 0 when it finds
/// something, 2 when it finds nothing and 8 when signatures conflict; any
/// other status is an error, never "nothing found".
fn signatures(rdev: u64) -> Result<Vec<Signature>, Refusal> {
    let path = number_path(rdev)?;
    let out = Command::new("blkid")
        .args(["-p", "-o", "export", &path])
        .output()
        .map_err(|e| Refusal("command-failed", format!("probing {path}: {e}")))?;
    probe_outcome(
        out.status.code(),
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
    )
    .map_err(|e| Refusal("command-failed", format!("probing {path}: {e}")))
}

/// [`signatures`] from the probe's exit status and output.
pub fn probe_outcome(
    status: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<Vec<Signature>, String> {
    match status {
        Some(0) => {
            let found = parse_probe(stdout);
            // On a partition, the probe also reports the partition's own
            // table entry (`PART_ENTRY_*`): that alone is no signature.
            let entry_only = stdout.lines().any(|l| l.starts_with("PART_ENTRY_"));
            if found.is_empty() && !entry_only {
                Err("the probe found something it didn't name".into())
            } else {
                Ok(found)
            }
        }
        Some(2) => Ok(Vec::new()),
        Some(8) => Ok(vec![Signature {
            offset: String::new(),
            kind: "conflicting signatures".into(),
            uuid: String::new(),
            label: String::new(),
        }]),
        other => Err(format!("status {other:?}: {}", stderr.trim())),
    }
}

/// Reads every byte range a probe looks at through `file`: a read error (a
/// failing disk, a bridge that drops reads) means the probe can't be
/// trusted, whatever it reported.
fn read_ranges(file: &File, ranges: &[(u64, u64)]) -> Result<(), Refusal> {
    let mut buf = vec![0u8; MIB as usize];
    for &(offset, len) in ranges {
        let mut done = 0;
        while done < len {
            let n = (len - done).min(MIB) as usize;
            file.read_exact_at(&mut buf[..n], offset + done)
                .map_err(|e| {
                    Refusal(
                        "command-failed",
                        format!("reading the disk at {}: {e}", offset + done),
                    )
                })?;
            done += n as u64;
        }
    }
    Ok(())
}

/// What is on a disk, by probing it and each partition, then reading the
/// probed ranges through `file`, an open of the whole disk.
fn read_contents(
    file: &File,
    size: u64,
    rdev: u64,
    parts: &[Partition],
) -> Result<Contents, Refusal> {
    let contents = Contents {
        signatures: signatures(rdev)?,
        partitions: parts
            .iter()
            .map(|p| {
                Ok(Region {
                    start: p.start,
                    size: p.size,
                    signatures: signatures(p.rdev)?,
                })
            })
            .collect::<Result<_, Refusal>>()?,
    };
    read_ranges(file, &erase_ranges(size, parts)?)?;
    Ok(contents)
}

/// What is on the disk at this stable path now, for a review.
pub fn contents(by_id: &str) -> Result<Contents, Refusal> {
    let meta = std::fs::metadata(by_id).map_err(io(by_id))?;
    if !meta.file_type().is_block_device() {
        return Err(Refusal("disk-not-found", format!("{by_id} is not a disk")));
    }
    let sys = sysfs_dir(meta.rdev())?;
    if is_partition(&sys)? {
        return Err(Refusal(
            "disk-no-identity",
            format!("{by_id} is a partition"),
        ));
    }
    let file = File::open(number_path(meta.rdev())?).map_err(io(by_id))?;
    let size = (&file).seek(SeekFrom::End(0)).map_err(io(by_id))?;
    read_contents(&file, size, meta.rdev(), &partitions(&sys)?)
}

/// What each disk of a plan holds now, saved in the plan as `contents` so
/// the run can compare.
pub fn review(disks: &[PlannedDisk]) -> Result<Value, Refusal> {
    let mut out = serde_json::Map::new();
    for d in disks {
        out.insert(d.by_id.clone(), json!(contents(&d.by_id)?));
    }
    Ok(Value::Object(out))
}

/// What a plan saw on this disk.
pub fn reviewed(plan: &Value, disk: &PlannedDisk) -> Result<Contents, Refusal> {
    serde_json::from_value(plan["contents"][&disk.by_id].clone()).map_err(|_| {
        Refusal(
            "plan-invalid",
            format!("the plan has no review of {}", disk.by_id),
        )
    })
}

fn kinds(signatures: &[Signature]) -> String {
    if signatures.is_empty() {
        return "nothing".into();
    }
    signatures
        .iter()
        .map(|s| s.kind.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// How a disk's contents differ from its review, if they do.
pub fn contents_change(reviewed: &Contents, now: &Contents) -> Option<String> {
    if reviewed == now {
        return None;
    }
    if reviewed
        .partitions
        .iter()
        .map(|p| (p.start, p.size))
        .ne(now.partitions.iter().map(|p| (p.start, p.size)))
    {
        return Some(format!(
            "its partitions changed ({} then, {} now)",
            reviewed.partitions.len(),
            now.partitions.len()
        ));
    }
    if reviewed.signatures != now.signatures {
        return Some(format!(
            "it held {} and holds {} now",
            kinds(&reviewed.signatures),
            kinds(&now.signatures)
        ));
    }
    Some("a partition holds something new".into())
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

fn claim(disk: &PlannedDisk) -> Result<Held, Refusal> {
    super::burnin::guard([(disk.id.as_str(), disk.by_id.as_str())])?;
    claim_device(disk)
}

/// Claims the confirmed disk exclusively and checks, under the claim, that
/// it is that disk and the only device with its identity.
///
/// A serial link is the identity of disks that report no WWN, such as most
/// behind USB bridges. Two such bridges can report the same serial: one
/// swapped for the other between review and run, with the same model, size,
/// partitions and signatures, would pass every check here. That is accepted;
/// with both attached, the shared identity refuses.
fn claim_device(disk: &PlannedDisk) -> Result<Held, Refusal> {
    let path = stable_path(disk)?;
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
    let sys = sysfs_dir(rdev)?;
    if is_partition(&sys)? {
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
    let found = device_identity(rdev, &disk.by_id)?;
    if let Some(why) = identity_mismatch(disk, &found) {
        return Err(Refusal("plan-stale", why));
    }
    if found.size_bytes != size {
        return Err(Refusal(
            "plan-stale",
            format!("{path} reports two different sizes"),
        ));
    }
    refuse_shared(&name, &found.id)?;
    Ok(Held {
        file,
        name,
        sys,
        rdev,
        size,
    })
}

/// The id the inventory gives a disk from its lsblk entry: its WWN, else its
/// serial, else its name.
pub fn listed_id(entry: &Value) -> String {
    let text = |k: &str| entry[k].as_str().unwrap_or_default().trim().to_owned();
    let (wwn, serial) = (text("wwn"), text("serial"));
    if !wwn.is_empty() {
        format!("wwn-{wwn}")
    } else if !serial.is_empty() {
        format!("serial-{serial}")
    } else {
        format!("name-{}", text("name"))
    }
}

/// A device's id, model, serial and size, read fresh from the device
/// itself (never from a cached SMART report).
fn device_identity(rdev: u64, by_id: &str) -> Result<PlannedDisk, Refusal> {
    let out = super::run(
        "lsblk-failed",
        "lsblk",
        &[
            "--json",
            "--bytes",
            "--nodeps",
            "--output",
            "NAME,SIZE,MODEL,SERIAL,WWN",
            &number_path(rdev)?,
        ],
    )?;
    let listing: Value =
        serde_json::from_str(&out).map_err(|e| Refusal("lsblk-failed", e.to_string()))?;
    let [entry] = listing["blockdevices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err(Refusal("lsblk-failed", format!("{by_id} isn't listed")));
    };
    let text = |k: &str| entry[k].as_str().unwrap_or_default().trim().to_owned();
    Ok(PlannedDisk {
        id: listed_id(entry),
        by_id: by_id.to_owned(),
        model: text("model"),
        serial: text("serial"),
        size_bytes: entry["size"].as_u64().unwrap_or(0),
    })
}

/// Refuses a disk whose id another block device also has now.
fn refuse_shared(name: &str, id: &str) -> Result<(), Refusal> {
    let out = super::run(
        "lsblk-failed",
        "lsblk",
        &["--json", "--nodeps", "--output", "NAME,TYPE,SERIAL,WWN"],
    )?;
    let listing: Value =
        serde_json::from_str(&out).map_err(|e| Refusal("lsblk-failed", e.to_string()))?;
    let devices = listing["blockdevices"]
        .as_array()
        .ok_or_else(|| Refusal("lsblk-failed", "no device list".into()))?;
    if let Some(other) = devices
        .iter()
        .find(|d| d["name"].as_str() != Some(name) && d["type"] == "disk" && listed_id(d) == id)
    {
        return Err(Refusal(
            "disk-no-identity",
            format!(
                "{name} shares its identity ({id}) with {}: a second NVMe namespace without its own id or a second path to the same disk; it can't be used (multipath isn't supported)",
                other["name"].as_str().unwrap_or("another device")
            ),
        ));
    }
    Ok(())
}

fn busy(why: String) -> Refusal {
    Refusal("disk-busy", why)
}

fn unknown(why: String) -> Refusal {
    Refusal(
        "disk-busy",
        format!("can't tell whether the disk is in use: {why}"),
    )
}

fn kernel_name(path: &str) -> Option<String> {
    let real = std::fs::canonicalize(path).ok()?;
    Some(real.file_name()?.to_string_lossy().into_owned())
}

/// The mount points in `/proc/self/mountinfo` text whose source device is
/// one of `names`; a source device that can't be resolved is an error.
pub fn mounted_from(
    mountinfo: &str,
    names: &[String],
    resolve: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            return Err(format!("an unreadable mount: {line}"));
        };
        let point = head.split(' ').nth(4).unwrap_or_default();
        let Some(source) = tail.split(' ').nth(1).filter(|s| s.starts_with("/dev/")) else {
            continue;
        };
        let name = resolve(source).ok_or_else(|| format!("{source} at {point} can't be found"))?;
        if names.contains(&name) {
            out.push(point.to_owned());
        }
    }
    Ok(out)
}

/// The kinds of rows in a `zpool status` configuration that aren't devices.
pub fn group_row(token: &str, pool: &str) -> bool {
    token == pool
        || token == "NAME"
        || ["cache", "logs", "spares", "special", "dedup"].contains(&token)
        || [
            "mirror-",
            "raidz1-",
            "raidz2-",
            "raidz3-",
            "draid",
            "spare-",
            "replacing-",
            "indirect-",
            "root-",
        ]
        .iter()
        .any(|p| token.starts_with(p))
}

/// Which imported pool, if any, uses one of `names` in `zpool status -P -L`
/// output. `ours` are this disk's own by-id link names; a device ZFS lists
/// as gone counts when it was one of them. Anything else unreadable is an
/// error.
pub fn zpool_user(
    status: &str,
    names: &[String],
    ours: &[String],
    resolve: impl Fn(&str) -> Option<String>,
) -> Result<Option<(String, String)>, String> {
    if status.trim().is_empty() || status.contains("no pools available") {
        return Ok(None);
    }
    let mut pool = String::new();
    let mut in_config = false;
    let mut pools = 0;
    for line in status.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("pool:") {
            pool = name.trim().to_owned();
            pools += 1;
            in_config = false;
            continue;
        }
        if trimmed.starts_with("config:") {
            in_config = true;
            continue;
        }
        if trimmed.starts_with("errors:") {
            in_config = false;
        }
        if !in_config || trimmed.is_empty() {
            continue;
        }
        let token = trimmed.split_whitespace().next().unwrap_or_default();
        if group_row(token, &pool) {
            continue;
        }
        if token.starts_with('/') {
            if let Some(name) = resolve(token) {
                if names.contains(&name) {
                    return Ok(Some((pool, name)));
                }
            } else if let Some(link) = token.strip_prefix(BY_ID) {
                let link = link.split("-part").next().unwrap_or(link);
                if ours.iter().any(|o| o == link) {
                    return Ok(Some((pool, link.to_owned())));
                }
            } else {
                return Err(format!("{token} of {pool} can't be found"));
            }
        } else if !token.is_empty() && token.chars().all(|c| c.is_ascii_digit()) {
            // A device ZFS can't find, listed by its GUID: "was PATH".
            let was = trimmed
                .split_once("was ")
                .map(|(_, p)| p.trim())
                .ok_or_else(|| format!("a missing device of {pool} with no path"))?;
            // A kernel name may belong to another disk by now: only a
            // stable path says which disk it was.
            let link = was
                .strip_prefix(BY_ID)
                .ok_or_else(|| format!("a missing device of {pool} was {was}"))?;
            if let Some(name) = resolve(was) {
                if names.contains(&name) {
                    return Ok(Some((pool, name)));
                }
                continue;
            }
            let link = link.split("-part").next().unwrap_or(link);
            if ours.iter().any(|o| o == link) {
                return Ok(Some((pool, link.to_owned())));
            }
        } else {
            return Err(format!("an unrecognised row of {pool}: {trimmed}"));
        }
    }
    if pools == 0 {
        return Err("unreadable zpool status".into());
    }
    Ok(None)
}

/// This disk's own `/dev/disk/by-id` link names.
fn own_links(name: &str) -> Result<Vec<String>, Refusal> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(BY_ID).map_err(io(BY_ID))? {
        let entry = entry.map_err(io(BY_ID))?;
        if kernel_name(&entry.path().to_string_lossy()).as_deref() == Some(name) {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(out)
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
            .map_err(|e| unknown(format!("{}: {e}", dir.display())))?
            .next()
            .transpose()
            .map_err(|e| unknown(format!("{}: {e}", dir.display())))?;
        if let Some(h) = holder {
            return Err(busy(format!(
                "{name} is held by {}",
                h.file_name().to_string_lossy()
            )));
        }
    }
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")
        .map_err(|e| unknown(format!("mounts: {e}")))?;
    let mounts = mounted_from(&mountinfo, &names, kernel_name).map_err(unknown)?;
    if let Some(point) = mounts.first() {
        return Err(busy(format!("{} is mounted at {point}", held.name)));
    }
    match std::fs::read_dir("/sys/fs/btrfs") {
        Ok(dirs) => {
            for fs in dirs {
                let fs = fs.map_err(|e| unknown(format!("btrfs: {e}")))?;
                if fs.file_name() == "features" {
                    continue;
                }
                let devices = fs.path().join("devices");
                for d in std::fs::read_dir(&devices)
                    .map_err(|e| unknown(format!("{}: {e}", devices.display())))?
                {
                    let d = d
                        .map_err(|e| unknown(format!("btrfs: {e}")))?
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
        Err(e) => return Err(unknown(format!("btrfs: {e}"))),
    }
    let swaps =
        std::fs::read_to_string("/proc/swaps").map_err(|e| unknown(format!("swap: {e}")))?;
    for line in swaps.lines().skip(1) {
        let source = line.split_whitespace().next().unwrap_or_default();
        let name =
            kernel_name(source).ok_or_else(|| unknown(format!("swap {source} can't be found")))?;
        if names.contains(&name) {
            return Err(busy(format!("{} is used for swap", held.name)));
        }
    }
    if let Some((pool, name)) = zfs_pool_using(&held.name, &names)? {
        return Err(busy(format!("{name} is part of the ZFS pool {pool}")));
    }
    Ok(())
}

/// The imported ZFS pool that uses the disk `disk`, whose own and partitions'
/// kernel names are `names`, and the name it uses. ZFS holds its disks without
/// showing up as a mount or a holder.
pub(crate) fn zfs_pool_using(
    disk: &str,
    names: &[String],
) -> Result<Option<(String, String)>, Refusal> {
    // Without the ZFS module loaded no pool can be imported.
    let zfs_loaded = Path::new("/sys/module/zfs")
        .try_exists()
        .map_err(|e| unknown(format!("zfs: {e}")))?;
    if !zfs_loaded {
        return Ok(None);
    }
    let out = Command::new("zpool")
        .args(["status", "-P", "-L"])
        .output()
        .map_err(|e| unknown(format!("zpool: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && !errors.contains("no pools available") {
        return Err(unknown(format!("zpool: {}", errors.trim())));
    }
    zpool_user(&text, names, &own_links(disk)?, kernel_name).map_err(unknown)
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
        .map_err(|e| Refusal("erase-failed", format!("flushing: {e}")))?;
    // Read back through the claim: every range holds zeros.
    let mut buf = vec![0u8; MIB as usize];
    for &(offset, len) in ranges {
        let mut done = 0;
        while done < len {
            let n = (len - done).min(MIB) as usize;
            file.read_exact_at(&mut buf[..n], offset + done)
                .map_err(|e| {
                    Refusal("erase-failed", format!("reading at {}: {e}", offset + done))
                })?;
            if buf[..n].iter().any(|b| *b != 0) {
                return Err(Refusal(
                    "erase-failed",
                    format!("{} doesn't read back as erased", offset + done),
                ));
            }
            done += n as u64;
        }
    }
    Ok(())
}

/// BLKRRPART through the claim: the kernel rereads the partition table of
/// a disk this descriptor holds exclusively, and refuses while any
/// partition on it is open.
#[allow(unsafe_code)]
fn reread_partitions(file: &File) -> std::io::Result<()> {
    const BLKRRPART: u32 = 0x125f;
    // SAFETY: BLKRRPART takes no argument (a null pointer is passed for the
    // variadic one) and the descriptor is an open block device that
    // outlives the call.
    let r = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            BLKRRPART as _,
            std::ptr::null_mut::<libc::c_void>(),
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// An erased disk, ready to be handed to a tool by its stable path.
///
/// `zpool`, `mkfs` and `sfdisk` open the path themselves once the claim is
/// gone, so a link that moved between the last check and the tool's own
/// open could still send them elsewhere. Checking that the path names the
/// erased device right before and right after leaves only that moment, and
/// a change seen afterwards is reported rather than passed over.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub by_id: String,
    rdev: u64,
    disk: PlannedDisk,
}

impl Prepared {
    /// Whether the stable path still names the erased device, by device
    /// number, identity and size.
    pub fn still(&self) -> Result<(), Refusal> {
        let moved = |why: String| Refusal("disk-changed", format!("{}: {why}", self.by_id));
        let meta = std::fs::metadata(&self.by_id).map_err(|e| moved(e.to_string()))?;
        if meta.rdev() != self.rdev {
            return Err(moved("it names another device now".into()));
        }
        let found = device_identity(self.rdev, &self.by_id)?;
        if let Some(why) = identity_mismatch(&self.disk, &found) {
            return Err(moved(why));
        }
        Ok(())
    }
}

/// Runs `tool` on erased disks, checking them right before and after; see
/// [`Prepared`].
pub fn handoff<T>(
    prepared: &[Prepared],
    tool: impl FnOnce() -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    for p in prepared {
        p.still()?;
    }
    let out = tool()?;
    for p in prepared {
        p.still().map_err(|e| {
            Refusal(
                "disk-changed",
                format!("{}; the change ran, so check the pool and its disks", e.1),
            )
        })?;
    }
    Ok(out)
}

/// A burn-in's hold on its disk: the same claim and checks as an erase,
/// kept for as long as the returned file is open.
pub fn claim_for_burn_in(disk: &PlannedDisk) -> Result<File, Refusal> {
    claim_device(disk).map(|held| held.file)
}

/// What a change has done so far, so a failure says exactly that.
#[derive(Debug, Default)]
pub struct Changes(Vec<String>);

impl Changes {
    pub fn done(&mut self, what: impl Into<String>) {
        self.0.push(what.into());
    }

    /// A failure as the owner should see it: unchanged when nothing was
    /// written yet, otherwise what was.
    pub fn fail(&self, e: Refusal) -> Refusal {
        if self.0.is_empty() {
            e
        } else {
            Refusal(
                "change-incomplete",
                format!("{}. Already changed: {}", e.1, self.0.join("; ")),
            )
        }
    }
}

/// Erases each disk of a plan in turn against its review, noting each one
/// done, so a later failure says which disks were already erased.
pub fn erase_all(
    plan: &Value,
    disks: &[PlannedDisk],
    changes: &mut Changes,
) -> Result<Vec<Prepared>, Refusal> {
    inventory::refuse_smart(disks.iter().map(|d| d.id.as_str())).map_err(|e| changes.fail(e))?;
    erase_all_held(plan, disks, changes)
}

/// [`erase_all`] for a caller that holds the Smart Pool records.
pub(super) fn erase_all_held(
    plan: &Value,
    disks: &[PlannedDisk],
    changes: &mut Changes,
) -> Result<Vec<Prepared>, Refusal> {
    let mut out = Vec::new();
    for d in disks {
        let prepared = reviewed(plan, d)
            .and_then(|r| erase_held(d, &r))
            .map_err(|e| changes.fail(e))?;
        changes.done(format!("{} {} was erased", d.model, d.serial));
        out.push(prepared);
    }
    Ok(out)
}

/// The partition `path` is partition `number` of the disk at `disk_path`,
/// inside it, by device numbers and sysfs; returns its kernel name.
pub fn verify_partition(path: &str, disk_path: &str, number: u32) -> Result<String, Refusal> {
    let moved = |why: String| Refusal("disk-changed", format!("{path}: {why}"));
    let part = std::fs::metadata(path).map_err(|e| moved(e.to_string()))?;
    let whole = std::fs::metadata(disk_path).map_err(|e| moved(e.to_string()))?;
    if !part.file_type().is_block_device() {
        return Err(moved("not a block device".into()));
    }
    let sys = sysfs_dir(part.rdev())?;
    if !is_partition(&sys)? {
        return Err(moved("not a partition".into()));
    }
    let parent = sys
        .parent()
        .ok_or_else(|| moved("no disk".into()))?
        .to_path_buf();
    if sysfs_dev(&parent.join("dev"))? != whole.rdev() {
        return Err(moved(format!("it isn't on {disk_path}")));
    }
    if sysfs_number(&sys.join("partition"))? != u64::from(number) {
        return Err(moved(format!("it isn't partition {number}")));
    }
    let start = sysfs_number(&sys.join("start"))?;
    let size = sysfs_number(&sys.join("size"))?;
    let disk_size = sysfs_number(&parent.join("size"))?;
    if start == 0 || size == 0 || start + size > disk_size {
        return Err(moved("its extent doesn't fit the disk".into()));
    }
    sys.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| moved("no name".into()))
}

/// The device-mapper device at `path` sits on exactly the partition
/// `partition` (a kernel name).
pub fn verify_mapper(path: &str, partition: &str) -> Result<(), Refusal> {
    let moved = |why: String| Refusal("disk-changed", format!("{path}: {why}"));
    let meta = std::fs::metadata(path).map_err(|e| moved(e.to_string()))?;
    let slaves = sysfs_dir(meta.rdev())?.join("slaves");
    let below: Vec<String> = std::fs::read_dir(&slaves)
        .map_err(|e| moved(e.to_string()))?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| moved(e.to_string()))?;
    if below != [partition] {
        return Err(moved(format!("it sits on {below:?}, not {partition}")));
    }
    Ok(())
}

/// Erases the confirmed disk, which must still hold what was reviewed; see
/// the module documentation.
pub fn erase(disk: &PlannedDisk, reviewed: &Contents) -> Result<Prepared, Refusal> {
    inventory::refuse_smart([disk.id.as_str()])?;
    erase_held(disk, reviewed)
}

/// [`erase`] for a caller that holds the Smart Pool records.
pub(super) fn erase_held(disk: &PlannedDisk, reviewed: &Contents) -> Result<Prepared, Refusal> {
    let held = claim(disk)?;
    let parts = partitions(&held.sys)?;
    refuse_in_use(&held, &parts)?;
    let now = read_contents(&held.file, held.size, held.rdev, &parts)?;
    if let Some(why) = contents_change(reviewed, &now) {
        return Err(Refusal(
            "plan-stale",
            format!(
                "{} {} changed since it was reviewed: {why}. Nothing was changed; review it again",
                disk.model, disk.serial
            ),
        ));
    }
    let ranges = erase_ranges(held.size, &parts)?;
    zero(&held.file, &ranges)?;
    finish_erase(disk, held)
}
fn finish_erase(disk: &PlannedDisk, held: Held) -> Result<Prepared, Refusal> {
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
                "{} was erased, but the kernel couldn't reread it ({e}); restart the server, then erase it again",
                held.name
            ),
        )
    })?;
    let left = partitions(&held.sys)?;
    if !left.is_empty() {
        return Err(Refusal(
            "erase-incomplete",
            format!(
                "{} was erased, but the kernel still lists {}; restart the server, then erase it again",
                held.name,
                left.iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let found = signatures(held.rdev).map_err(|e| {
        Refusal(
            "erase-incomplete",
            format!("checking {}: {}", held.name, e.1),
        )
    })?;
    if !found.is_empty() {
        return Err(Refusal(
            "erase-incomplete",
            format!(
                "{} still shows {}; erase it again",
                held.name,
                kinds(&found)
            ),
        ));
    }
    let prepared = Prepared {
        by_id: disk.by_id.clone(),
        rdev: held.rdev,
        disk: disk.clone(),
    };
    drop(held);
    let _ = super::try_run("udevadm", &["settle", "--timeout=10"]);
    prepared.still()?;
    Ok(prepared)
}

/// The refusal of a disk that a VM is given.
pub(super) fn given_to_vm(disk: &StorageDisk) -> Option<Refusal> {
    let DiskRole::Vm { vm, pool, away } = &disk.role else {
        return None;
    };
    let name = format!("{} {}", disk.disk.model, disk.disk.serial);
    Some(Refusal(
        "disk-in-use",
        if *away {
            format!(
                "{name} is given to the VM {vm} on the pool {pool}, which can't be read now. If the VM won't come back, free the disk first, in its details"
            )
        } else {
            format!(
                "{name} is given to the VM {vm}. If the VM no longer needs it, take it out of the VM first"
            )
        },
    ))
}

/// The disk a `disk-erase` may erase: not the system's, not in a pool, not
/// in use, not being burned in, with a stable path that names only it.
fn erasable(inventory: &[StorageDisk], id: &str) -> Result<(PlannedDisk, DiskRole), Refusal> {
    let disk = inventory
        .iter()
        .find(|d| d.disk.id == id)
        .ok_or_else(|| Refusal("disk-not-found", id.into()))?;
    if let Some(refused) = given_to_vm(disk) {
        return Err(refused);
    }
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
        DiskRole::InUse { reason } if reason.ends_with(super::smart_pools::LEFT_BEFORE) => {
            return Err(Refusal("disk-in-use", format!("{name} {reason}")));
        }
        DiskRole::InUse { reason } => {
            return Err(Refusal(
                "disk-in-use",
                format!("{name} is in use ({reason}); stop using it first"),
            ));
        }
        _ => {}
    }
    if disk.identity_shared {
        return Err(shared_identity(disk));
    }
    if super::burnin::running(id) {
        return Err(Refusal("disk-busy", format!("{name} is being burned in")));
    }
    let planned = PlannedDisk::of(disk);
    stable_path(&planned)?;
    Ok((planned, disk.role.clone()))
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
        let state = self.state.durable_checked()?;
        let warning = state.vm_warning()?;
        let inventory = inventory::gather(&state)?;
        let (disk, role) = erasable(&inventory, id)?;
        crate::vms::refuse_vm_erase(&self.state, id)?;
        let device = inventory
            .iter()
            .find(|d| d.disk.id == id)
            .map(|d| d.disk.name.clone())
            .unwrap_or_default();
        Ok(json!({
            "disk": id,
            "device": device,
            "contents": review(std::slice::from_ref(&disk))?,
            "disks": [disk],
            "role": role,
            "erases": "disk",
            "stepIds": ["disk-erase"],
            "vmPoolWarning": warning,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let [confirmed]: [PlannedDisk; 1] =
                    serde_json::from_value(plan["disks"].clone())
                        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
                let role: DiskRole = serde_json::from_value(plan["role"].clone())
                    .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
                let durable = state.durable_checked()?;
                durable.check_vm_warning(&plan["vmPoolWarning"])?;
                let inventory = inventory::gather(&durable)?;
                let (now, now_role) = erasable(&inventory, &confirmed.id)?;
                crate::vms::refuse_vm_erase(&state, &confirmed.id)?;
                if let Some(why) = identity_mismatch(&confirmed, &now) {
                    return Err(Refusal("plan-stale", why));
                }
                if now.by_id != confirmed.by_id || now_role != role {
                    return Err(Refusal(
                        "plan-stale",
                        format!(
                            "{} changed since it was reviewed; nothing was changed, review it again",
                            confirmed.id
                        ),
                    ));
                }
                progress("disk-erase");
                erase(&confirmed, &reviewed(&plan, &confirmed)?)?;
                state.update_durable(|s| {
                    s.disk_erased(&confirmed.id);
                    Ok(())
                })?;
                Ok(json!({ "erased": confirmed.id }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Frozen under the same exclusive claim as the first wipe. Until the
/// job records Verified all ranges remain pending, including overlaps.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wipe {
    disk: PlannedDisk,
    geometry: Vec<(u64, u64)>,
    ranges: Vec<(u64, u64)>,
    sectors: std::collections::BTreeMap<u64, String>,
}
fn nonzero(
    file: &File,
    ranges: &[(u64, u64)],
) -> Result<std::collections::BTreeMap<u64, String>, Refusal> {
    use sha2::{Digest, Sha256};
    let mut sectors = std::collections::BTreeMap::new();
    for &(offset, len) in ranges {
        let mut bytes = vec![0; len as usize];
        file.read_exact_at(&mut bytes, offset)
            .map_err(|e| unknown(e.to_string()))?;
        for (i, s) in bytes.chunks(512).enumerate() {
            if s.iter().any(|b| *b != 0) {
                sectors.insert(
                    offset + i as u64 * 512,
                    data_encoding::HEXLOWER.encode(&Sha256::digest(s)),
                );
            }
        }
    }
    Ok(sectors)
}
impl Wipe {
    fn check(&self, file: &File, size: u64, parts: &[Partition]) -> Result<(), Refusal> {
        let original: Vec<_> = self
            .geometry
            .iter()
            .map(|&(start, size)| Partition {
                name: String::new(),
                start,
                size,
                rdev: 0,
            })
            .collect();
        if self.geometry.len() != 2
            || self.ranges != erase_ranges(size, &original)?
            || parts
                .iter()
                .any(|p| !self.geometry.contains(&(p.start, p.size)))
            || nonzero(file, &self.ranges)?
                .iter()
                .any(|(k, v)| self.sectors.get(k) != Some(v))
        {
            return Err(Refusal(
                "plan-stale",
                "unexpected data or geometry during wipe recovery".into(),
            ));
        }
        Ok(())
    }
}
pub(super) fn resume_wipe(
    disk: &PlannedDisk,
    ids: [&str; 2],
    saved: Option<Wipe>,
    persist: impl FnOnce(&Wipe) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let held = claim(disk)?;
    let parts = partitions(&held.sys)?;
    refuse_in_use(&held, &parts)?;
    let wipe = if let Some(w) = saved {
        if &w.disk != disk {
            return Err(unknown("wipe identity changed".into()));
        }
        w.check(&held.file, held.size, &parts)?;
        w
    } else {
        if parts.len() != 2 {
            return Err(unknown("missing original partitions".into()));
        }
        for (i, id) in ids.iter().enumerate() {
            if verify_partition(
                &format!("/dev/disk/by-partuuid/{id}"),
                &disk.by_id,
                i as u32 + 1,
            )? != parts[i].name
            {
                return Err(unknown("partition changed before wipe".into()));
            }
        }
        let ranges = erase_ranges(held.size, &parts)?;
        Wipe {
            disk: disk.clone(),
            geometry: parts.iter().map(|p| (p.start, p.size)).collect(),
            sectors: nonzero(&held.file, &ranges)?,
            ranges,
        }
    };
    persist(&wipe)?;
    let split = signature_ranges(0, held.size).len();
    zero(&held.file, &wipe.ranges[..split])?;
    super::smart_pools::boundary("wipe-gpt", 0);
    zero(&held.file, &wipe.ranges)?;
    finish_erase(disk, held).map(drop)
}

/// Partitions whose type and contents were read from the disk lately. The
/// kernel numbers every disk it attaches anew, so a number never comes back.
static PROBED: std::sync::Mutex<
    std::collections::BTreeMap<(String, u64, String, bool), std::time::Instant>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());
const PROBE_VALID: std::time::Duration = std::time::Duration::from_secs(600);

/// Records are updated while the data partition may already be in use.
/// Hold only the records partition exclusively. Whole-disk preparation
/// continues to use the normal erase claim and handoff. Without `exclusive`
/// nobody waits for this read, but what it reads may be only half written.
pub(super) fn records_partition(
    disk: &PlannedDisk,
    records_guid: &str,
    data_guid: &str,
    encrypted: bool,
    writable: bool,
    exclusive: bool,
) -> Result<File, Refusal> {
    super::burnin::guard([(disk.id.as_str(), disk.by_id.as_str())])?;
    let path = stable_path(disk)?;
    let whole = std::fs::metadata(path).map_err(io(path))?;
    let sys = sysfs_dir(whole.rdev())?;
    let name = sys
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| unknown("missing kernel name".into()))?;
    let p1 = format!("/dev/disk/by-partuuid/{records_guid}");
    let p2 = format!("/dev/disk/by-partuuid/{data_guid}");
    let file = open_records(&p1, writable, exclusive)?;
    let rdev = file.metadata().map_err(io(&p1))?.rdev();
    let first = verify_partition(&number_path(rdev)?, path, 1)?;
    let second = verify_partition(&p2, path, 2)?;
    let parts = partitions(&sys)?;
    let [a, b] = parts.as_slice() else {
        return Err(unknown("unexpected partition count".into()));
    };
    if a.name != first
        || a.rdev != rdev
        || a.start != MIB
        || a.size != 64 * MIB
        || b.name != second
        || b.start < a.start + a.size
    {
        return Err(unknown("unexpected records partition geometry".into()));
    }
    let sequence = sys.join("diskseq");
    let sequence = std::fs::read_to_string(&sequence).map_err(io(&sequence.to_string_lossy()))?;
    for (part, guid, label, kind) in [
        (
            a,
            records_guid,
            "enzimos-rec",
            "9c3f4b8e-5a1d-4e7b-9b2a-7d3c1e5f6a10",
        ),
        (
            b,
            data_guid,
            "enzimos-pool",
            if encrypted {
                "ca7d7ccb-63ed-4c53-861c-1742536059cc"
            } else {
                "e6d6d379-f507-44c2-a23c-238f2a3df928"
            },
        ),
    ] {
        let key = (sequence.clone(), part.rdev, guid.to_owned(), encrypted);
        let probed = PROBED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied();
        if probed.is_some_and(|at| at.elapsed() < PROBE_VALID) {
            continue;
        }
        let probe = super::run(
            "probe-failed",
            "blkid",
            &["-p", "-o", "export", &number_path(part.rdev)?],
        )?;
        for (field, expected) in [
            ("PART_ENTRY_SCHEME", "gpt"),
            ("PART_ENTRY_NAME", label),
            ("PART_ENTRY_TYPE", kind),
            ("PART_ENTRY_UUID", guid),
        ] {
            if !probe
                .lines()
                .any(|line| line.split_once('=') == Some((field, expected)))
            {
                return Err(unknown(format!("unexpected {field} on {}", part.name)));
            }
        }
        if part.rdev == rdev && !parse_probe(&probe).is_empty() {
            return Err(unknown("unexpected signature on records partition".into()));
        }
        let mut probed = PROBED.lock().unwrap_or_else(|e| e.into_inner());
        probed.retain(|_, at| at.elapsed() < PROBE_VALID);
        probed.insert(key, std::time::Instant::now());
    }
    let found = device_identity(whole.rdev(), path)?;
    if let Some(why) = identity_mismatch(disk, &found) {
        return Err(Refusal("disk-changed", why));
    }
    refuse_shared(name, &found.id)?;
    if std::fs::metadata(path).map_err(io(path))?.rdev() != whole.rdev() {
        return Err(Refusal("disk-changed", path.into()));
    }
    Ok(file)
}

fn open_records(path: &str, writable: bool, exclusive: bool) -> Result<File, Refusal> {
    let alone = if exclusive { libc::O_EXCL } else { 0 };
    let mut options = std::fs::OpenOptions::new();
    options
        .read(true)
        .write(writable)
        .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT | alone);
    // Another part of the server may be reading the records right now.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match options.open(path) {
            Err(e)
                if e.raw_os_error() == Some(libc::EBUSY) && std::time::Instant::now() < until =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            opened => return opened.map_err(io(path)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs root and a loop device"]
    fn a_shared_read_of_records_neither_waits_nor_blocks() {
        let backing = tempfile::NamedTempFile::new().unwrap();
        backing.as_file().set_len(MIB).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("losetup").args(args).output();
            let out = out.unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let dev = run(&["--find", "--show", backing.path().to_str().unwrap()]);
        let start = std::time::Instant::now();
        let held = open_records(&dev, true, true);
        let shared = open_records(&dev, false, false);
        drop(held.unwrap());
        let held = open_records(&dev, true, true);
        let took = start.elapsed();
        let refused = open_records(&dev, false, true);
        run(&["--detach", &dev]);
        assert!(shared.is_ok() && held.is_ok() && refused.is_err());
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }

    fn disk(id: &str, by_id: &str, serial: &str) -> PlannedDisk {
        PlannedDisk {
            id: id.into(),
            by_id: by_id.into(),
            model: "WDC WD40EFRX".into(),
            serial: serial.into(),
            size_bytes: 4_000_787_030_016,
        }
    }

    fn part(name: &str, start: u64, size: u64) -> Partition {
        Partition {
            name: name.into(),
            start,
            size,
            rdev: 0,
        }
    }

    #[test]
    fn every_signature_area_of_the_disk_and_its_partitions_is_zeroed() {
        let size = 300 << 30;
        let parts = [part("sdb1", MIB, 200 << 30)];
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
    fn wipe_retries_use_the_original_geometry_and_reject_new_sectors() {
        let size = 128 * MIB;
        let f = tempfile::tempfile().unwrap();
        f.set_len(size).unwrap();
        let parts = [part("a", MIB, 64 * MIB), part("b", 65 * MIB, 62 * MIB)];
        let ranges = erase_ranges(size, &parts).unwrap();
        f.write_all_at(&[9; 512], 65 * MIB + 512).unwrap();
        let saved = Wipe {
            disk: disk("id", "path", "serial"),
            geometry: parts.iter().map(|p| (p.start, p.size)).collect(),
            sectors: nonzero(&f, &ranges).unwrap(),
            ranges,
        };
        zero(&f, &signature_ranges(0, size)).unwrap();
        saved.check(&f, size, &[]).unwrap();
        f.write_all_at(&[8; 512], 65 * MIB + 512).unwrap();
        assert!(saved.check(&f, size, &[]).is_err());
        f.write_all_at(&[9; 512], 65 * MIB + 512).unwrap();
        zero(&f, &saved.ranges).unwrap();
        saved.check(&f, size, &[]).unwrap();
        assert!(nonzero(&f, &saved.ranges).unwrap().is_empty());
    }
    #[test]
    fn a_small_device_is_zeroed_once_without_overlap() {
        assert_eq!(signature_ranges(0, MIB), [(0, MIB)]);
        assert_eq!(signature_ranges(0, 6 * MIB), [(0, EDGE), (EDGE, 2 * MIB)]);
    }

    #[test]
    fn a_partition_past_the_end_of_the_disk_is_refused() {
        let parts = [part("sdb1", 10 * MIB, 100 * MIB)];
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
    fn only_a_path_that_names_one_device_is_accepted() {
        assert!(stable_path(&disk("serial-A1", "/dev/disk/by-id/ata-WDC_A1", "A1")).is_ok());
        assert!(stable_path(&disk("wwn-0x5", "/dev/disk/by-id/wwn-0x5", "")).is_ok());
        for link in [
            "nvme-eui.002538b231b4a3f1",
            "nvme-Samsung_SSD_980_PRO_1TB_S5GXNF0R123456_1",
        ] {
            let path = format!("/dev/disk/by-id/{link}");
            assert!(
                stable_path(&disk("serial-S5", &path, "S5")).is_ok(),
                "{link}"
            );
        }
        for path in [
            "/dev/sdb",
            "/dev/disk/by-id/ata-WDC_A1-part1",
            "/dev/disk/by-path/pci-0000:00:1f.2-ata-1",
            "/dev/disk/by-id/../../sdb",
            // The NVMe compatibility link can name any namespace.
            "/dev/disk/by-id/nvme-Samsung_SSD_980_PRO_1TB_S5GXNF0R123456",
            "/dev/disk/by-id/dm-name-crypt",
        ] {
            let refused = stable_path(&disk("serial-A1", path, "A1")).unwrap_err();
            assert_eq!(refused.0, "disk-no-identity", "{path}");
        }
        let refused = stable_path(&disk("name-sdb", "/dev/disk/by-id/ata-WDC", "")).unwrap_err();
        assert_eq!(refused.0, "disk-no-identity");
    }

    #[test]
    fn identities_follow_the_inventory() {
        assert_eq!(
            listed_id(&json!({"name": "sdb", "wwn": "0x5000c5", "serial": "A1"})),
            "wwn-0x5000c5"
        );
        assert_eq!(
            listed_id(&json!({"name": "sdb", "wwn": null, "serial": "A1 "})),
            "serial-A1"
        );
        assert_eq!(
            listed_id(&json!({"name": "vdb", "wwn": null, "serial": null})),
            "name-vdb"
        );
    }

    fn resolve(path: &str) -> Option<String> {
        path.strip_prefix("/dev/")
            .filter(|n| !n.contains('/') && !n.starts_with("gone"))
            .map(String::from)
    }

    #[test]
    fn a_mount_from_the_disk_or_a_partition_is_found() {
        let names = vec!["sdz1".to_owned()];
        let info = "36 35 98:0 / /mnt/a rw,noatime master:1 - ext4 /dev/sdz1 rw\n\
                    37 35 98:1 / /srv rw - btrfs /dev/sdy rw\n\
                    38 35 0:40 / /null rw - tmpfs sdz1 rw\n";
        assert_eq!(mounted_from(info, &names, resolve).unwrap(), ["/mnt/a"]);
        assert!(
            mounted_from(info, &["sdx".to_owned()], resolve)
                .unwrap()
                .is_empty()
        );
        // A source that can't be found can't be ruled out.
        let gone = "39 35 98:2 / /mnt/b rw - xfs /dev/gone1 rw\n";
        assert!(mounted_from(gone, &names, resolve).is_err());
    }

    #[test]
    fn imported_pool_members_are_found_and_unreadable_status_refuses() {
        let names = vec!["sdy1".to_owned()];
        let ours = vec!["wwn-0xAA".to_owned()];
        let status = "  pool: tank\n state: ONLINE\nconfig:\n\n\tNAME        STATE\n\ttank        ONLINE\n\t  mirror-0  ONLINE\n\t    /dev/sdz1  ONLINE\n\t    /dev/sdy1  ONLINE\n\tcache\n\t  /dev/nvme9n1  ONLINE\n\nerrors: No known data errors\n";
        assert_eq!(
            zpool_user(status, &names, &ours, resolve).unwrap(),
            Some(("tank".to_owned(), "sdy1".to_owned()))
        );
        assert_eq!(
            zpool_user(status, &["sdx".to_owned()], &ours, resolve).unwrap(),
            None
        );
        assert_eq!(
            zpool_user("no pools available\n", &names, &ours, resolve).unwrap(),
            None
        );
        // A gone device that was this disk, by its own link.
        let degraded = "  pool: tank\nconfig:\n\n\tNAME  STATE\n\ttank  DEGRADED\n\t  mirror-0  DEGRADED\n\t    /dev/sdz1  ONLINE\n\t    1234567890  UNAVAIL  0 0 0  was /dev/disk/by-id/wwn-0xAA-part1\n\nerrors: No known data errors\n";
        assert_eq!(
            zpool_user(degraded, &names, &ours, resolve).unwrap(),
            Some(("tank".to_owned(), "wwn-0xAA".to_owned()))
        );
        // Another disk that's gone is not this one.
        assert_eq!(
            zpool_user(degraded, &names, &["wwn-0xBB".to_owned()], resolve).unwrap(),
            None
        );
        // A hot-removed member still listed by its absent by-id path,
        // including before ZFS transitions its state out of ONLINE.
        for state in ["REMOVED", "UNAVAIL", "FAULTED", "OFFLINE", "ONLINE"] {
            let pulled = format!(
                "  pool: tank\nconfig:\n\n\tNAME  STATE\n\ttank  DEGRADED\n\t  mirror-0  DEGRADED\n\t    /dev/sdz1  ONLINE\n\t    /dev/disk/by-id/wwn-0xAA-part1  {state}  0 0 0\n\nerrors: No known data errors\n"
            );
            assert_eq!(
                zpool_user(&pulled, &names, &["wwn-0xBB".to_owned()], resolve).unwrap(),
                None
            );
            assert_eq!(
                zpool_user(&pulled, &names, &ours, resolve).unwrap(),
                Some(("tank".to_owned(), "wwn-0xAA".to_owned()))
            );
        }
        for unreadable in [
            "garbage\n",
            "  pool: tank\nconfig:\n\t/dev/gone1  ONLINE\n",
            "  pool: tank\nconfig:\n\t/dev/gone1  REMOVED\n",
            "  pool: tank\nconfig:\n\t1234  UNAVAIL\n",
            "  pool: tank\nconfig:\n\t1234  UNAVAIL  was /dev/sdq1\n",
            "  pool: tank\nconfig:\n\tsomething-new  ONLINE\n",
        ] {
            assert!(
                zpool_user(unreadable, &names, &ours, resolve).is_err(),
                "{unreadable}"
            );
        }
    }

    #[test]
    fn probe_results_are_strict() {
        assert_eq!(probe_outcome(Some(2), "", "").unwrap(), []);
        let ext4 =
            "DEVNAME=/dev/block/8:18\nUUID=u1\nTYPE=ext4\nUSAGE=filesystem\nSBMAGIC_OFFSET=1080\n";
        assert_eq!(
            probe_outcome(Some(0), ext4, "").unwrap(),
            [Signature {
                offset: "1080".into(),
                kind: "ext4".into(),
                uuid: "u1".into(),
                label: String::new()
            }]
        );
        let table = "DEVNAME=/dev/block/8:16\nPTUUID=p1\nPTTYPE=gpt\n";
        assert_eq!(
            probe_outcome(Some(0), table, "").unwrap()[0].kind,
            "gpt partition table"
        );
        assert_eq!(
            probe_outcome(Some(8), "", "").unwrap()[0].kind,
            "conflicting signatures"
        );
        // A probe that fails, or answers without naming anything, is an
        // error, never "nothing found".
        for status in [Some(1), Some(4), None] {
            assert!(
                probe_outcome(status, "", "read error").is_err(),
                "{status:?}"
            );
        }
        assert!(probe_outcome(Some(0), "DEVNAME=/dev/block/8:16\n", "").is_err());
        // An empty partition: only its table entry.
        let entry = "DEVNAME=/dev/block/8:17\nPART_ENTRY_SCHEME=gpt\nPART_ENTRY_UUID=e1\nPART_ENTRY_NUMBER=1\n";
        assert_eq!(probe_outcome(Some(0), entry, "").unwrap(), []);
    }

    #[test]
    fn a_failure_says_what_had_already_changed() {
        let mut changes = Changes::default();
        let refused = changes.fail(Refusal("disk-busy", "in use".into()));
        assert_eq!(refused.0, "disk-busy");
        changes.done("SN1 was erased");
        changes.done("autoexpand was turned on for tank");
        let failed = changes.fail(Refusal("replace-failed", "zpool refused".into()));
        assert_eq!(failed.0, "change-incomplete");
        assert_eq!(
            failed.1,
            "zpool refused. Already changed: SN1 was erased; autoexpand was turned on for tank"
        );
    }

    #[test]
    fn a_disk_that_changed_after_its_review_is_caught() {
        let empty = Contents::default();
        assert_eq!(contents_change(&empty, &empty), None);
        let ext4 = Contents {
            signatures: Vec::new(),
            partitions: vec![Region {
                start: MIB,
                size: 100 * MIB,
                signatures: vec![Signature {
                    offset: "0x438".into(),
                    kind: "ext4".into(),
                    uuid: "u1".into(),
                    label: String::new(),
                }],
            }],
        };
        let why = contents_change(&empty, &ext4).unwrap();
        assert!(why.contains("partitions changed"), "{why}");
        let mut reformatted = ext4.clone();
        reformatted.partitions[0].signatures[0].uuid = "u2".into();
        let why = contents_change(&ext4, &reformatted).unwrap();
        assert!(why.contains("holds something new"), "{why}");
        let whole = Contents {
            signatures: vec![Signature {
                offset: "0x10040".into(),
                kind: "btrfs".into(),
                uuid: "b".into(),
                label: "tank".into(),
            }],
            partitions: Vec::new(),
        };
        let why = contents_change(&empty, &whole).unwrap();
        assert!(why.contains("held nothing and holds btrfs"), "{why}");
    }
}
