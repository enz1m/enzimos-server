//! Disk inventory gathering and pure role classification.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use enzimos_server_protocol::{DiskRole, PoolKind, StorageDisk};
use serde_json::Value;

use super::state::Durable;
use super::{IMPORT_ROOT, try_run};
use crate::operation::Refusal;

/// The sector Unraid starts its data and parity partitions at.
const UNRAID_START_SECTOR: u64 = 64;

/// One block device as `lsblk` reports it, with its partitions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub fstype: String,
    pub label: String,
    pub uuid: String,
    pub pttype: String,
    pub read_only: bool,
    /// Partition start in 512-byte sectors.
    pub start: Option<u64>,
    pub mountpoints: Vec<String>,
    pub children: Vec<Block>,
    /// The raw `lsblk` entry, for the disk summary.
    pub raw: Value,
}

impl Block {
    pub fn from_lsblk(entry: &Value) -> Self {
        let text = |key: &str| entry[key].as_str().unwrap_or_default().trim().to_owned();
        Self {
            name: text("name"),
            kind: text("type"),
            size: entry["size"].as_u64().unwrap_or(0),
            fstype: text("fstype"),
            label: text("label"),
            uuid: text("uuid"),
            pttype: text("pttype"),
            read_only: entry["ro"].as_bool().unwrap_or(false),
            start: entry["start"].as_u64(),
            mountpoints: entry["mountpoints"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(str::to_owned))
                .collect(),
            children: entry["children"]
                .as_array()
                .into_iter()
                .flatten()
                .map(Block::from_lsblk)
                .collect(),
            raw: entry.clone(),
        }
    }

    fn partitions(&self) -> impl Iterator<Item = &Block> {
        self.children.iter().filter(|c| c.kind == "part")
    }

    /// This device and everything below it.
    fn all(&self) -> Vec<&Block> {
        let mut out = vec![self];
        for child in &self.children {
            out.extend(child.all());
        }
        out
    }
}

/// A ZFS label, from `zdb -l`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZfsLabel {
    pub pool: String,
    pub guid: String,
    pub host: String,
    pub txg: u64,
}

/// What classification needs besides the disk itself.
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// ZFS labels by device name (`sdb1`).
    pub zfs_labels: BTreeMap<String, ZfsLabel>,
    /// LVM physical volumes by device name: the volume group and whether it
    /// has a thin pool.
    pub lvm: BTreeMap<String, (String, bool)>,
    /// Devices of imported ZFS pools by device name, with the pool name.
    pub zfs_devices: BTreeMap<String, String>,
    /// Pools this server manages.
    pub managed: Durable,
    /// The Unraid flash drive's configuration, by device name.
    pub unraid_flash: BTreeMap<String, UnraidFlash>,
}

/// What the Unraid flash drive says about its array.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnraidFlash {
    pub server_name: String,
    pub shares: Vec<String>,
    /// The array's data and parity disks as its configuration names them.
    pub array_disks: Vec<String>,
    pub parity_disks: Vec<String>,
    /// Its other pools that can be adopted.
    pub caches: Vec<super::cache::CacheConfig>,
    /// Shares that may have some of their files on such a pool.
    pub cached_shares: Vec<String>,
}

fn is_system_mount(mount: &str) -> bool {
    matches!(
        mount,
        "/" | "/boot" | "/efi" | "/boot/efi" | "/usr" | "/var" | "/home" | "[SWAP]"
    )
}

/// Classifies every disk. Unraid parity needs the data disks' sizes, so it
/// is decided after the first pass.
pub fn classify_all(disks: &[Block], context: &Context) -> Vec<DiskRole> {
    let mut roles: Vec<DiskRole> = disks.iter().map(|d| classify(d, context)).collect();
    let largest_data = disks
        .iter()
        .zip(&roles)
        .filter(|(_, r)| matches!(r, DiskRole::UnraidData { .. }))
        .map(|(d, _)| d.size)
        .max();
    for (disk, role) in disks.iter().zip(roles.iter_mut()) {
        if *role == DiskRole::UnraidParity && largest_data.is_none_or(|largest| disk.size < largest)
        {
            *role = DiskRole::Unknown {
                reason: "a partition with no file system".into(),
            };
        }
    }
    roles
}

pub(crate) const ENCRYPTED: &str = "Holds encrypted files this server can't read. They may belong to another system or a virtual machine";

/// Classifies one disk. `UnraidParity` here means "shaped like parity"; see
/// [`classify_all`].
pub fn classify(disk: &Block, context: &Context) -> DiskRole {
    let devices = disk.all();
    if devices
        .iter()
        .any(|d| d.mountpoints.iter().any(|m| is_system_mount(m)))
    {
        return DiskRole::System;
    }
    for pool in &context.managed.pools {
        let ours_zfs = devices
            .iter()
            .any(|d| context.zfs_devices.get(&d.name) == Some(&pool.name));
        let ours_btrfs = !pool.uuid.is_empty()
            && devices
                .iter()
                .any(|d| d.fstype == "btrfs" && d.uuid == pool.uuid);
        if ours_zfs || ours_btrfs {
            return DiskRole::Pool {
                pool: pool.name.clone(),
            };
        }
    }
    // Mounted somewhere other than the import area: in use, leave it alone.
    if let Some(mount) = devices
        .iter()
        .flat_map(|d| d.mountpoints.iter())
        .find(|m| !m.starts_with(IMPORT_ROOT))
    {
        return DiskRole::InUse {
            reason: format!("mounted at {mount}"),
        };
    }
    if let Some(device) = devices.iter().find(|d| d.fstype == "zfs_member") {
        let label = context
            .zfs_labels
            .get(&device.name)
            .cloned()
            .unwrap_or_default();
        return DiskRole::ZfsMember {
            pool: label.pool,
            guid: label.guid,
            last_host: label.host,
        };
    }
    if let Some((vg, thin)) = devices.iter().find_map(|d| context.lvm.get(&d.name)) {
        return if *thin && vg == "pve" {
            DiskRole::ProxmoxLvmThin {
                volume_group: vg.clone(),
            }
        } else {
            DiskRole::Unknown {
                reason: format!("LVM physical volume in {vg}"),
            }
        };
    }
    if devices.iter().any(|d| d.fstype == "LVM2_member") {
        return DiskRole::Unknown {
            reason: "LVM physical volume".into(),
        };
    }
    if let Some(flash) = devices
        .iter()
        .find_map(|d| context.unraid_flash.get(&d.name))
    {
        return DiskRole::UnraidFlash {
            server_name: flash.server_name.clone(),
            shares: flash.shares.clone(),
            array_disks: flash.array_disks.clone(),
            parity_disks: flash.parity_disks.clone(),
            cached_shares: flash.cached_shares.clone(),
        };
    }
    // An encrypted Unraid data disk: a LUKS partition at sector 64. Once
    // unlocked, its mapping holds the file system.
    if let [only] = disk.partitions().collect::<Vec<_>>().as_slice()
        && only.start == Some(UNRAID_START_SECTOR)
        && only.fstype == "crypto_LUKS"
    {
        let mapping = only.children.iter().find(|c| c.kind == "crypt");
        return DiskRole::UnraidData {
            filesystem: mapping.map(|m| m.fstype.clone()).unwrap_or_default(),
            encrypted: true,
            unlocked: super::unraid::unlocked(only),
        };
    }
    // A start partition next to it says nothing about what is at stake.
    for (kind, reason) in [
        ("crypto_LUKS", ENCRYPTED),
        ("linux_raid_member", "Part of a RAID of another system"),
    ] {
        if devices.iter().any(|d| d.fstype == kind) {
            return DiskRole::Unknown {
                reason: reason.into(),
            };
        }
    }
    let partitions: Vec<&Block> = disk.partitions().collect();
    if let [only] = partitions.as_slice()
        && only.start == Some(UNRAID_START_SECTOR)
    {
        match only.fstype.as_str() {
            "xfs" | "btrfs" => {
                return DiskRole::UnraidData {
                    filesystem: only.fstype.clone(),
                    encrypted: false,
                    unlocked: String::new(),
                };
            }
            "" if only.children.is_empty() => return DiskRole::UnraidParity,
            _ => {}
        }
    }
    if partitions.is_empty() && disk.fstype.is_empty() {
        return DiskRole::Empty;
    }
    let data = std::iter::once(disk)
        .chain(partitions.iter().copied())
        .filter(|d| {
            [
                "ext4", "ext3", "ext2", "xfs", "btrfs", "ntfs", "exfat", "vfat", "f2fs",
            ]
            .contains(&d.fstype.as_str())
        })
        // Not the small start partition in front of Windows or Linux.
        .max_by_key(|d| d.size);
    if let Some(data) = data {
        return DiskRole::PlainData {
            filesystem: data.fstype.clone(),
            label: data.label.clone(),
        };
    }
    DiskRole::Unknown {
        reason: if partitions.iter().all(|p| p.fstype.is_empty()) {
            "partitions with no file system".into()
        } else {
            let kinds: Vec<&str> = partitions
                .iter()
                .map(|p| p.fstype.as_str())
                .filter(|f| !f.is_empty())
                .collect();
            format!("unrecognised contents: {}", kinds.join(", "))
        },
    }
}

/// Parses the first label of `zdb -l DEVICE`.
pub fn parse_zdb_label(output: &str) -> ZfsLabel {
    let mut label = ZfsLabel::default();
    for line in output.lines() {
        let Some((key, value)) = line.trim().split_once(": ") else {
            continue;
        };
        let value = value.trim().trim_matches('\'').to_owned();
        match key {
            "name" if label.pool.is_empty() => label.pool = value,
            "pool_guid" if label.guid.is_empty() => label.guid = value,
            "hostname" if label.host.is_empty() => label.host = value,
            "txg" if label.txg == 0 => label.txg = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    label
}

/// Gives all disks of a pool the system that used it last. A disk that was away names an earlier
/// one.
fn name_last_hosts(labels: &mut BTreeMap<String, ZfsLabel>) {
    let mut last: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for label in labels.values() {
        let known = last.entry(label.guid.clone()).or_default();
        if label.txg >= known.0 {
            *known = (label.txg, label.host.clone());
        }
    }
    for label in labels.values_mut() {
        label.host.clone_from(&last[&label.guid].1);
    }
}

/// Parses `zpool list -v -H -P -L`: device names under each pool.
pub fn parse_zpool_devices(output: &str) -> BTreeMap<String, String> {
    let mut devices = BTreeMap::new();
    let mut pool = String::new();
    for line in output.lines() {
        let first = line.trim_start().split('\t').next().unwrap_or_default();
        // Class headers (`cache`, `special`, ...) and some class members are
        // printed without indentation, like pools; devices are paths.
        if !line.starts_with('\t')
            && !first.starts_with('/')
            && !super::layout::CLASSES.iter().any(|(c, _)| *c == first)
        {
            pool = first.to_owned();
        } else if let Some(device) = line.trim_start().split('\t').next()
            && let Some(name) = device.strip_prefix("/dev/")
        {
            devices.insert(name.to_owned(), pool.clone());
        }
    }
    devices
}

/// The preferred `/dev/disk/by-id` link for each kernel disk name: WWN first,
/// then the transport's own name with the serial.
pub fn by_id_links(dir: &Path) -> BTreeMap<String, String> {
    // Only links that name one device: the NVMe compatibility link without
    // a namespace number can name any namespace of the controller.
    let rank = |link: &str| {
        if link.starts_with("wwn-") {
            0
        } else if link.starts_with("nvme-eui.") {
            1
        } else if link.starts_with("nvme-nvme.") {
            2
        } else {
            3
        }
    };
    let mut best: BTreeMap<String, String> = BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let link = entry.file_name().to_string_lossy().into_owned();
        if !super::erase::stable_link(&link) {
            continue;
        }
        let Ok(target) = std::fs::canonicalize(entry.path()) else {
            continue;
        };
        let Some(name) = target.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        match best.get(&name) {
            Some(current) if (rank(current), current.as_str()) <= (rank(&link), link.as_str()) => {}
            _ => {
                best.insert(name, link);
            }
        }
    }
    best.into_iter()
        .map(|(name, link)| (name, format!("{}/{link}", dir.display())))
        .collect()
}

fn read_unraid_flash(device: &str) -> Option<UnraidFlash> {
    let mount = format!("/run/enzimos-server-system/flash-{device}");
    std::fs::create_dir_all(&mount).ok()?;
    try_run(
        "mount",
        &[
            "-t",
            "vfat",
            "-o",
            "ro,nosuid,nodev,noexec",
            &format!("/dev/{device}"),
            &mount,
        ],
    )?;
    let config = Path::new(&mount).join("config");
    let has_config = config.is_dir();
    let server = std::fs::read_to_string(config.join("ident.cfg"))
        .ok()
        .and_then(|ident| {
            ident.lines().find_map(|l| {
                l.strip_prefix("NAME=")
                    .map(|v| v.trim().trim_matches('"').to_owned())
            })
        })
        .unwrap_or_default();
    let mut shares: Vec<String> = std::fs::read_dir(config.join("shares"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".cfg")
                .map(str::to_owned)
        })
        .collect();
    shares.sort();
    let cached_shares = shares
        .iter()
        .filter(|name| {
            std::fs::read_to_string(config.join(format!("shares/{name}.cfg")))
                .is_ok_and(|text| super::unraid::uses_cache_and_array(&text))
        })
        .cloned()
        .collect();
    let mut caches: Vec<super::cache::CacheConfig> = std::fs::read_dir(config.join("pools"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().into_string().ok()?;
            let text = std::fs::read_to_string(e.path()).ok()?;
            super::cache::parse_pool_cfg(file.strip_suffix(".cfg")?, &text)
        })
        .collect();
    caches.sort_by(|a, b| a.name.cmp(&b.name));
    let assigned = std::fs::read_to_string(config.join("disk.cfg"))
        .map(|text| super::unraid::parse_disk_cfg(&text))
        .unwrap_or_default();
    let (parity, data): (Vec<_>, Vec<_>) = assigned.into_iter().partition(|(_, p)| *p);
    let mut array_disks: Vec<String> = data.into_iter().map(|(n, _)| n).collect();
    let parity_disks: Vec<String> = parity.into_iter().map(|(n, _)| n).collect();
    // Before an array has been started, only disk.cfg names its disks.
    if array_disks.is_empty() {
        array_disks = std::fs::read(config.join("super.dat"))
            .map(|bytes| super::unraid::parse_super_dat(&bytes))
            .unwrap_or_default();
    }
    let _ = try_run("umount", &[&mount]);
    let _ = std::fs::remove_dir(&mount);
    has_config.then_some(UnraidFlash {
        server_name: server,
        shares,
        array_disks,
        parity_disks,
        caches,
        cached_shares,
    })
}

// Cached ZFS labels by device name, GUID, and size so inventory scans do not wake spun-down disks.
static LABELS: std::sync::Mutex<BTreeMap<String, (String, u64, ZfsLabel)>> =
    std::sync::Mutex::new(BTreeMap::new());

fn zfs_label(disk: &str, device: &Block) -> Option<ZfsLabel> {
    let cache = LABELS.lock().expect("label cache");
    if let Some((uuid, size, label)) = cache.get(&device.name)
        && *uuid == device.uuid
        && *size == device.size
    {
        return Some(label.clone());
    }
    drop(cache);
    let path = format!("/dev/{}", device.name);
    let out = super::silent::output(Some(disk), "zdb", &["-l", &path])?;
    if !out.status.success() {
        return None;
    }
    let label = parse_zdb_label(&String::from_utf8_lossy(&out.stdout));
    LABELS.lock().expect("label cache").insert(
        device.name.clone(),
        (device.uuid.clone(), device.size, label.clone()),
    );
    Some(label)
}

/// Reads the labels again from now on: a pool can have been elsewhere since.
pub fn forget_labels() {
    LABELS.lock().expect("label cache").clear();
}

/// The kernel names of all block devices that answer, partitions and mappings too, with the
/// kind of data that udev found on each.
pub fn devices() -> BTreeMap<String, String> {
    fn add(devices: &[Value], out: &mut BTreeMap<String, String>) {
        for device in devices {
            if let Some(name) = device["kname"].as_str() {
                let kind = device["fstype"].as_str().unwrap_or_default();
                out.insert(name.to_owned(), kind.to_owned());
            }
            if let Some(children) = device["children"].as_array() {
                add(children, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    let listed = super::silent::lsblk(&["--json", "--output", "NAME,KNAME,FSTYPE"]);
    add(&listed.unwrap_or_default(), &mut out);
    out
}

/// Whether the device `upper` is a partition or a mapping of `lower`, and so shows its data.
pub fn is_below(lower: &str, upper: &str) -> bool {
    let lower = Path::new("/sys/class/block").join(lower);
    lower.join(upper).exists() || lower.join("holders").join(upper).exists()
}

/// Disks from `lsblk` alone, reading nothing from them: for the work that
/// runs on a timer and must not wake a disk that is resting.
pub fn passive() -> Vec<enzimos_server_protocol::Disk> {
    passive_checked().unwrap_or_default()
}

/// The same, or nothing when they can't be listed.
pub fn passive_checked() -> Option<Vec<enzimos_server_protocol::Disk>> {
    let args = [&LISTED[..], &["--nodeps"]].concat();
    super::silent::lsblk(&args).map(|l| listed(&l))
}

/// Those of them that answer: nothing else may be run on a disk.
pub fn answering() -> Vec<enzimos_server_protocol::Disk> {
    let mut disks = passive();
    disks.retain(|d| !super::silent::is(&d.name));
    disks
}

/// The same for one disk, so that one that doesn't answer holds up no other.
pub fn passive_one(name: &str) -> Option<enzimos_server_protocol::Disk> {
    let path = format!("/dev/{name}");
    let args = [&LISTED[..], &["--nodeps", &path]].concat();
    let listing: Value = serde_json::from_str(&super::try_run("lsblk", &args)?).ok()?;
    listed(listing["blockdevices"].as_array()?).pop()
}

const LISTED: [&str; 4] = [
    "--json",
    "--bytes",
    "--output",
    "NAME,TYPE,SIZE,MODEL,SERIAL,WWN,ROTA,TRAN",
];

fn listed(devices: &[Value]) -> Vec<enzimos_server_protocol::Disk> {
    devices
        .iter()
        .filter(|d| d["type"] == "disk")
        .filter(|d| {
            let name = d["name"].as_str().unwrap_or_default();
            !crate::query::is_virtual_block_device(name)
        })
        .map(|d| crate::query::disk(d, &Value::Null))
        .collect()
}

/// Reads the system and classifies every disk.
// Every destructive provider gathers again before execution. Classify
// unresolved Smart members here, before either dashboard can select them.
pub(super) static SMART: std::sync::OnceLock<super::smart_pools::IntentMount> =
    std::sync::OnceLock::new();
pub fn protect_smart(mount: super::smart_pools::IntentMount) {
    SMART.set(mount).expect("one intent mount per service");
}

/// What the Smart Pool records say about disks.
#[derive(Clone, Default)]
pub(super) struct SmartDisks {
    pub(super) protected: BTreeSet<String>,
    pub(super) released: BTreeSet<String>,
    pub(super) before: BTreeMap<String, String>,
    /// They couldn't be read, so a disk that looks empty may not be free.
    unknown: bool,
}

/// What the records said last, for [`gather_for_page`].
static LAST: std::sync::Mutex<Option<SmartDisks>> = std::sync::Mutex::new(None);

/// The disks of all Smart Pools as read last. While that is unknown,
/// [`gather_for_page`] offers no disk as free either.
pub(super) fn last_protected() -> BTreeSet<String> {
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    last.as_ref()
        .map_or_else(BTreeSet::new, |disks| disks.protected.clone())
}

pub(crate) fn smart_store() -> Result<Option<super::smart_pools::Store>, Refusal> {
    SMART
        .get()
        .cloned()
        .map(super::smart_pools::Store::review)
        .transpose()
}

/// Every Smart Pool's disks by id, with the pool's name.
/// Not for callers that hold the Smart Pool records themselves.
pub fn smart_pool_disks() -> Result<BTreeMap<String, String>, Refusal> {
    smart_store()?
        .map(|s| s.disks_with_pool())
        .transpose()
        .map(Option::unwrap_or_default)
}

/// Refuses disks that a Smart Pool has taken since they were chosen.
/// Not for callers that hold the Smart Pool records themselves.
pub(super) fn refuse_smart<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), Refusal> {
    let Some(protected) = smart_store()?.map(|s| s.protected_disks()).transpose()? else {
        return Ok(());
    };
    match ids.into_iter().find(|id| protected.contains(*id)) {
        Some(id) => Err(Refusal(
            "disk-in-use",
            format!("{id} belongs to a Smart Pool now; nothing was changed"),
        )),
        None => Ok(()),
    }
}

pub fn gather(managed: &Durable) -> Result<Vec<StorageDisk>, Refusal> {
    gather_by(managed, false, lsblk_full, || {
        smart_store()?
            .map(|s| s.disk_inventory())
            .transpose()
            .map(Option::unwrap_or_default)
    })
}

/// `gather` for UI display: falls back to the last Smart Pool records while they can't be read.
pub fn gather_for_page(managed: &Durable) -> Result<Vec<StorageDisk>, Refusal> {
    let last = || {
        LAST.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    gather_by(managed, true, super::silent::lsblk, || {
        let Some(mount) = SMART.get().cloned() else {
            return Ok(SmartDisks::default());
        };
        let silent = !super::silent::disks().is_empty();
        let wait = std::time::Duration::from_secs(if silent { 2 } else { 20 });
        let read = super::smart_pools::in_turn(&mount, wait, |s| s.disk_inventory())
            .and_then(std::convert::identity);
        match read {
            Ok(read) => {
                *last() = Some(read.clone());
                Ok(read)
            }
            Err(e) if e.1 == super::smart_pools::BUSY => Ok(last().clone().unwrap_or(SmartDisks {
                unknown: true,
                ..SmartDisks::default()
            })),
            Err(e) => Err(e),
        }
    })
}

pub(crate) fn gather_with(
    managed: &Durable,
    store: Option<&super::smart_pools::Store>,
) -> Result<Vec<StorageDisk>, Refusal> {
    gather_by(managed, false, lsblk_full, || {
        store
            .map(super::smart_pools::Store::disk_inventory)
            .transpose()
            .map(Option::unwrap_or_default)
    })
}

/// For decisions about disks: every disk with what is on it, or nothing.
fn lsblk_full(args: &[&str]) -> Option<Vec<Value>> {
    let listing = super::silent::run("lsblk", args)?;
    let mut listing: Value = serde_json::from_str(&listing).ok()?;
    Some(std::mem::take(listing["blockdevices"].as_array_mut()?))
}

// Read `records` last so slow disk commands do not hold the records lock and recent Smart Pool claims are visible.
fn gather_by(
    managed: &Durable,
    display: bool,
    lsblk: impl FnOnce(&[&str]) -> Option<Vec<Value>>,
    records: impl FnOnce() -> Result<SmartDisks, Refusal>,
) -> Result<Vec<StorageDisk>, Refusal> {
    // Another scan must not see our temporary flash mount in lsblk and
    // skip the configuration that identifies the encrypted cache.
    static FLASH_SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let scan = FLASH_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    let disks: Vec<Block> = lsblk(&[
        "--json",
        "--bytes",
        "--tree",
        "--output",
        "NAME,TYPE,SIZE,MODEL,SERIAL,WWN,ROTA,TRAN,FSTYPE,LABEL,UUID,PTTYPE,PARTTYPE,PARTUUID,START,RO,MOUNTPOINTS",
    ])
    .ok_or_else(|| Refusal("lsblk-failed", "the disks can't be listed right now".into()))?
    .iter()
    .map(Block::from_lsblk)
    .filter(|b| b.kind == "disk")
    .filter(|b| !crate::query::is_virtual_block_device(&b.name))
    .collect();
    let mut context = Context {
        managed: managed.clone(),
        ..Context::default()
    };
    for (disk, device) in disks
        .iter()
        .flat_map(|disk| disk.all().into_iter().map(move |d| (disk, d)))
    {
        if device.fstype == "vfat"
            && device.label == "UNRAID"
            && device.mountpoints.is_empty()
            && !super::silent::is(&disk.name)
            && let Some(flash) = read_unraid_flash(&device.name)
        {
            context.unraid_flash.insert(device.name.clone(), flash);
        }
    }
    drop(scan);
    for (disk, device) in disks
        .iter()
        .flat_map(|disk| disk.all().into_iter().map(move |d| (disk, d)))
    {
        if device.fstype == "zfs_member"
            && let Some(label) = zfs_label(&disk.name, device)
        {
            context.zfs_labels.insert(device.name.clone(), label);
        }
    }
    name_last_hosts(&mut context.zfs_labels);
    let open = super::silent::run("zpool", &["list", "-v", "-H", "-P", "-L"]);
    if let Some(out) = &open {
        context.zfs_devices = parse_zpool_devices(out);
    }
    // Every member the pool's status names, cache and special disks
    // included, by its kernel name.
    for pool in context
        .managed
        .pools
        .iter()
        .filter(|p| p.kind == PoolKind::Zfs && open.is_some())
    {
        for vdev in super::layout::vdevs(&pool.name).0 {
            for path in vdev.disks {
                if let Ok(real) = std::fs::canonicalize(&path)
                    && let Some(name) = real.file_name().and_then(|n| n.to_str())
                {
                    context
                        .zfs_devices
                        .insert(name.to_owned(), pool.name.clone());
                }
            }
        }
    }
    // Looking for foreign volume groups would wake every Smart disk.
    // The page already recognises the records partition below. Decisions
    // about disks still get the complete LVM report.
    let skip = disks
        .iter()
        .filter(|disk| display && disk.partitions().any(records_partition))
        .map(|disk| disk.name.clone())
        .collect();
    context.lvm = lvm_volumes(&skip);
    let roles = classify_all(&disks, &context);
    let links = by_id_links(Path::new("/dev/disk/by-id"));
    // An adopted array's disks, its kept parity disk included, belong to it.
    let arrays = super::array::member_disks(&managed.pools);
    let reports: Vec<Value> = disks
        .iter()
        .map(|block| {
            crate::query::smart_report(&block.name, block.raw["rota"].as_bool().unwrap_or(false))
        })
        .collect();
    let silent = super::silent::disks();
    let SmartDisks {
        protected,
        released,
        before,
        unknown,
    } = records()?;
    Ok(mark_shared(
        disks
            .iter()
            .zip(roles)
            .zip(reports)
            .map(|((block, role), smart)| {
                let disk = crate::query::disk(&block.raw, &smart);
                let role = owned_role(
                    role,
                    arrays.get(&disk.id).or(recorded_owner(managed, &disk.id)),
                );
                let role = match role {
                    DiskRole::Pool { pool } if replaced(managed, &pool, &disk) => {
                        let changed = managed
                            .away
                            .get(&disk.id)
                            .is_some_and(|a| a.changed.is_some());
                        DiskRole::Replaced { pool, changed }
                    }
                    DiskRole::ZfsMember { pool, guid, .. } if left_zfs(&context, &pool, &guid) => {
                        let changed = managed
                            .away
                            .values()
                            .any(|a| a.pool == pool && a.changed.as_ref() == Some(&disk.id));
                        DiskRole::Replaced { pool, changed }
                    }
                    DiskRole::Empty | DiskRole::System | DiskRole::InUse { .. } => role,
                    role => unfinished(managed, &disk)
                        .map_or(role, |pool| DiskRole::Unfinished { pool }),
                };
                let role = if protected.contains(&disk.id)
                    || block.all().iter().any(|d| {
                        records_partition(d)
                            && !d.raw["partuuid"]
                                .as_str()
                                .is_some_and(|id| released.contains(id))
                    }) {
                    let pool = block
                        .all()
                        .into_iter()
                        .find_map(|d| before.get(d.raw["partuuid"].as_str()?));
                    DiskRole::InUse {
                        reason: match pool {
                            Some(pool) => format!(
                                "was part of {pool} on another server and {}",
                                super::smart_pools::LEFT_BEFORE
                            ),
                            None => "Smart Pool member or recovery disk".into(),
                        },
                    }
                } else {
                    role
                };
                let role =
                    match role {
                        DiskRole::System | DiskRole::Pool { .. } | DiskRole::InUse { .. } => role,
                        role => match managed.controllers(&block.name) {
                            Err(e) => DiskRole::InUse { reason: e.1 },
                            Ok(controllers) => managed
                                .vms_of(&disk.id, &controllers)
                                .next()
                                .map_or(role, |v| DiskRole::Vm {
                                    vm: v.vm.clone(),
                                    pool: v.pool.clone(),
                                    away: crate::vms::disks::away_last_seen(v),
                                }),
                        },
                    };
                let silent = silent.contains(&block.name) || block.raw["silent"] == true;
                let mut disk = StorageDisk {
                    disk,
                    role: known_role(role, silent, unknown),
                    by_id: links.get(&block.name).cloned().unwrap_or_default(),
                    identity_shared: false,
                    silent,
                };
                if let Some(role) = cache_role(block, &disk, &context) {
                    disk.role = role;
                }
                disk
            })
            .collect::<Vec<_>>(),
    ))
}

/// An encrypted disk that the Unraid flash drive names as a cache.
fn cache_role(block: &Block, disk: &StorageDisk, context: &Context) -> Option<DiskRole> {
    if !matches!(&disk.role, DiskRole::Unknown { reason } if reason == ENCRYPTED) {
        return None;
    }
    let partitions: Vec<&Block> = block.partitions().collect();
    let [only] = partitions.as_slice() else {
        return None;
    };
    let config = context
        .unraid_flash
        .values()
        .flat_map(|f| &f.caches)
        .find(|c| super::unraid::names_disk(&c.disk, disk))?;
    (only.fstype == "crypto_LUKS").then(|| DiskRole::UnraidCache {
        pool: config.name.clone(),
        uuid: config.uuid.clone(),
        unlocked: super::unraid::unlocked(only),
    })
}

/// Pool owning `id` in saved state; protects the disk even when the pool is not imported.
pub fn recorded_owner<'a>(managed: &'a Durable, id: &str) -> Option<&'a String> {
    let leaving = managed.leaving.iter().map(|l| &l.pool);
    (managed.pools.iter().chain(leaving))
        .find(|p| p.disks.iter().any(|d| d == id))
        .map(|p| &p.name)
}

/// Whether a disk carries the ZFS pool `pool`, which is open without it.
fn left_zfs(context: &Context, pool: &str, guid: &str) -> bool {
    context.managed.pools.iter().any(|p| {
        p.kind == PoolKind::Zfs && p.name == pool && !guid.is_empty() && p.pool_guid == guid
    }) && context.zfs_devices.values().any(|p| p == pool)
}

fn replaced(managed: &Durable, pool: &str, disk: &enzimos_server_protocol::Disk) -> bool {
    managed.replaced_disks.get(&disk.id).map(String::as_str) == Some(pool)
        && managed
            .pools
            .iter()
            .all(|p| !p.disks.contains(&disk.id) && !super::mirror::uses(p, &disk.name))
}

fn unfinished(managed: &Durable, disk: &enzimos_server_protocol::Disk) -> Option<String> {
    let attempt = managed.replacements.get(&disk.id)?;
    let pool = managed.pools.iter().find(|p| p.name == attempt.pool)?;
    let used = managed.pools.iter().any(|p| p.disks.contains(&disk.id))
        || super::mirror::uses(pool, &disk.name);
    (!used && super::mirror::is_unfinished(pool, &disk.id, attempt)).then(|| pool.name.clone())
}

/// The role of a disk that a pool owns, whatever its contents say.
pub fn owned_role(role: DiskRole, owner: Option<&String>) -> DiskRole {
    match owner {
        Some(pool) if role != DiskRole::System => DiskRole::Pool { pool: pool.clone() },
        _ => role,
    }
}

/// What is on a disk that doesn't answer is not known, so nothing may use it.
fn known_role(role: DiskRole, silent: bool, unknown: bool) -> DiskRole {
    let reason = match role {
        DiskRole::System | DiskRole::Pool { .. } | DiskRole::InUse { .. } => return role,
        _ if silent => "it doesn't answer",
        _ if unknown => "Smart storage is busy",
        _ => return role,
    };
    DiskRole::InUse {
        reason: reason.into(),
    }
}

/// Marks disks whose id another listed disk also has.
pub fn mark_shared(mut disks: Vec<StorageDisk>) -> Vec<StorageDisk> {
    let ids: Vec<String> = disks.iter().map(|d| d.disk.id.clone()).collect();
    for d in &mut disks {
        d.identity_shared = ids.iter().filter(|id| **id == d.disk.id).count() > 1;
    }
    disks
}

fn records_partition(d: &Block) -> bool {
    d.raw["parttype"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("9c3f4b8e-5a1d-4e7b-9b2a-7d3c1e5f6a10"))
}

/// LVM physical volumes and whether their volume group has a thin pool.
/// Reading the metadata activates nothing.
fn lvm_volumes(skip: &BTreeSet<String>) -> BTreeMap<String, (String, bool)> {
    let mut out = BTreeMap::new();
    let Some(pvs) = super::silent::lvm_except(
        "pvs",
        &["--reportformat", "json", "-o", "pv_name,vg_name"],
        skip,
    ) else {
        return out;
    };
    let lvs = super::silent::lvm_except(
        "lvs",
        &["--reportformat", "json", "-o", "vg_name,segtype"],
        skip,
    )
    .unwrap_or_default();
    let lvs: Value = serde_json::from_str(&lvs).unwrap_or(Value::Null);
    let thin_groups: Vec<String> = lvs["report"][0]["lv"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|lv| lv["segtype"] == "thin-pool")
        .filter_map(|lv| lv["vg_name"].as_str().map(str::to_owned))
        .collect();
    let pvs: Value = serde_json::from_str(&pvs).unwrap_or(Value::Null);
    for pv in pvs["report"][0]["pv"].as_array().into_iter().flatten() {
        let (Some(name), Some(vg)) = (pv["pv_name"].as_str(), pv["vg_name"].as_str()) else {
            continue;
        };
        let name = name.trim_start_matches("/dev/").to_owned();
        out.insert(name, (vg.to_owned(), thin_groups.iter().any(|g| g == vg)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_pool_disk_stays_protected_without_its_pool_imported() {
        let managed = Durable {
            pools: vec![crate::storage::state::ManagedPool {
                name: "tank".into(),
                kind: PoolKind::Zfs,
                layout: enzimos_server_protocol::PoolLayout::Mirror,
                disks: vec!["wwn-a".into()],
                uuid: String::new(),
                datasets: Vec::new(),
                array: None,
                encrypted: false,
                tpm_auto_unlock: false,
                pool_guid: String::new(),
                luks_members: Vec::new(),
            }],
            ..Default::default()
        };
        // Not imported: the disk only looks like a foreign ZFS member.
        let looks = DiskRole::ZfsMember {
            pool: "tank".into(),
            guid: "1".into(),
            last_host: "server".into(),
        };
        assert_eq!(
            owned_role(looks.clone(), recorded_owner(&managed, "wwn-a")),
            DiskRole::Pool {
                pool: "tank".into()
            }
        );
        assert_eq!(
            owned_role(looks.clone(), recorded_owner(&managed, "wwn-b")),
            looks
        );
        assert_eq!(
            owned_role(DiskRole::System, recorded_owner(&managed, "wwn-a")),
            DiskRole::System
        );
        // Nor is it free before its pool is completely forgotten.
        let pool = managed.pools[0].clone();
        let managed = Durable {
            leaving: vec![crate::storage::state::Leaving::new(pool, None)],
            ..Default::default()
        };
        assert!(managed.has_pool("tank"));
        assert_eq!(recorded_owner(&managed, "wwn-a").unwrap(), "tank");
    }

    #[test]
    fn a_shared_identity_is_marked_on_every_holder() {
        let one = |name: &str, serial: &str| StorageDisk {
            disk: enzimos_server_protocol::Disk {
                name: name.into(),
                id: format!("serial-{serial}"),
                model: "M".into(),
                serial: serial.into(),
                size_bytes: 1,
                rotational: false,
                transport: "nvme".into(),
                health: enzimos_server_protocol::DiskHealth::Good,
                health_notes: Vec::new(),
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role: DiskRole::Empty,
            by_id: String::new(),
            identity_shared: false,
            silent: false,
        };
        let marked = mark_shared(vec![
            one("nvme0n1", "S1"),
            one("nvme0n2", "S1"),
            one("sda", "A"),
        ]);
        let shared: Vec<bool> = marked.iter().map(|d| d.identity_shared).collect();
        assert_eq!(shared, [true, true, false]);
    }
    use crate::storage::state::ManagedPool;
    use enzimos_server_protocol::{PoolKind, PoolLayout};

    fn part(name: &str, start: u64, fstype: &str) -> Block {
        Block {
            name: name.into(),
            kind: "part".into(),
            start: Some(start),
            fstype: fstype.into(),
            ..Block::default()
        }
    }

    fn disk(name: &str, size: u64, parts: Vec<Block>) -> Block {
        Block {
            name: name.into(),
            kind: "disk".into(),
            size,
            pttype: if parts.is_empty() {
                String::new()
            } else {
                "gpt".into()
            },
            children: parts,
            ..Block::default()
        }
    }

    const TB: u64 = 1_000_000_000_000;

    /// The classification table from the plan (section 3.1), one row each.
    #[test]
    fn classification_table() {
        let mut context = Context::default();
        context.zfs_labels.insert(
            "sdb1".into(),
            ZfsLabel {
                pool: "tank".into(),
                guid: "123".into(),
                host: "truenas".into(),
                txg: 1,
            },
        );
        context.lvm.insert("sdf3".into(), ("pve".into(), true));
        context.lvm.insert("sdg1".into(), ("data".into(), false));
        context.unraid_flash.insert(
            "sdh1".into(),
            UnraidFlash {
                server_name: "demo1".into(),
                shares: vec!["media".into()],
                ..UnraidFlash::default()
            },
        );
        context.zfs_devices.insert("sdk1".into(), "ours".into());
        context.managed.pools.push(ManagedPool {
            name: "ours".into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Mirror,
            disks: vec![],
            uuid: String::new(),
            datasets: vec![],
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        });
        context.managed.pools.push(ManagedPool {
            name: "fast".into(),
            kind: PoolKind::Btrfs,
            layout: PoolLayout::Mirror,
            disks: vec![],
            uuid: "u-1".into(),
            datasets: vec![],
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        });
        let mut root = part("sda2", 2048, "ext4");
        root.mountpoints = vec!["/".into()];
        let mut flash = part("sdh1", 2048, "vfat");
        flash.label = "UNRAID".into();
        let mut btrfs_member = part("sdl1", 2048, "btrfs");
        btrfs_member.uuid = "u-1".into();
        let mut mounted = part("sdm1", 2048, "ext4");
        mounted.mountpoints = vec!["/mnt/usb".into()];
        let mut imported = part("sdn1", 64, "xfs");
        imported.mountpoints = vec![format!("{IMPORT_ROOT}/unraid/disks/1")];
        let disks = vec![
            disk("sda", TB, vec![part("sda1", 2048, "vfat"), root]),
            disk(
                "sdb",
                4 * TB,
                vec![
                    part("sdb1", 2048, "zfs_member"),
                    part("sdb9", 7_000_000, ""),
                ],
            ),
            disk("sdc", 8 * TB, vec![part("sdc1", 64, "xfs")]),
            disk("sdd", 4 * TB, vec![part("sdd1", 64, "btrfs")]),
            disk("sde", 10 * TB, vec![part("sde1", 64, "")]),
            disk(
                "sdf",
                2 * TB,
                vec![
                    part("sdf1", 34, ""),
                    part("sdf2", 2048, "vfat"),
                    part("sdf3", 4096, "LVM2_member"),
                ],
            ),
            disk("sdg", 2 * TB, vec![part("sdg1", 2048, "LVM2_member")]),
            disk("sdh", 32_000_000_000, vec![flash]),
            disk("sdi", 2 * TB, vec![part("sdi1", 2048, "ntfs")]),
            disk("sdj", 2 * TB, vec![]),
            disk(
                "sdk",
                2 * TB,
                vec![part("sdk1", 2048, "zfs_member"), part("sdk9", 1, "")],
            ),
            disk("sdl", 2 * TB, vec![btrfs_member]),
            disk("sdm", 2 * TB, vec![mounted]),
            disk("sdn", 4 * TB, vec![imported]),
            disk(
                "sdo",
                2 * TB,
                vec![part("sdo1", 2048, ""), part("sdo2", 9999, "")],
            ),
            disk("sdp", 2 * TB, vec![part("sdp1", 2048, "crypto_LUKS")]),
        ];
        let roles = classify_all(&disks, &context);
        let expected = [
            DiskRole::System,
            DiskRole::ZfsMember {
                pool: "tank".into(),
                guid: "123".into(),
                last_host: "truenas".into(),
            },
            DiskRole::UnraidData {
                filesystem: "xfs".into(),
                encrypted: false,
                unlocked: String::new(),
            },
            DiskRole::UnraidData {
                filesystem: "btrfs".into(),
                encrypted: false,
                unlocked: String::new(),
            },
            DiskRole::UnraidParity,
            DiskRole::ProxmoxLvmThin {
                volume_group: "pve".into(),
            },
            DiskRole::Unknown {
                reason: "LVM physical volume in data".into(),
            },
            DiskRole::UnraidFlash {
                server_name: "demo1".into(),
                shares: vec!["media".into()],
                array_disks: vec![],
                parity_disks: vec![],
                cached_shares: vec![],
            },
            DiskRole::PlainData {
                filesystem: "ntfs".into(),
                label: String::new(),
            },
            DiskRole::Empty,
            DiskRole::Pool {
                pool: "ours".into(),
            },
            DiskRole::Pool {
                pool: "fast".into(),
            },
            DiskRole::InUse {
                reason: "mounted at /mnt/usb".into(),
            },
            DiskRole::UnraidData {
                filesystem: "xfs".into(),
                encrypted: false,
                unlocked: String::new(),
            },
            DiskRole::Unknown {
                reason: "partitions with no file system".into(),
            },
            DiskRole::Unknown {
                reason: ENCRYPTED.into(),
            },
        ];
        for ((disk, role), expected) in disks.iter().zip(&roles).zip(expected) {
            assert_eq!(*role, expected, "{}", disk.name);
        }
    }

    #[test]
    fn zdb_label_and_zpool_devices() {
        let label = parse_zdb_label(
            "------------------------------------\nLABEL 0\n------------------------------------\n    version: 5000\n    name: 'tank'\n    state: 1\n    txg: 4\n    pool_guid: 1234567\n    hostid: 99\n    hostname: 'truenas'\n    vdev_children: 1\n    vdev_tree:\n        type: 'mirror'\n        guid: 77\n",
        );
        assert_eq!(
            label,
            ZfsLabel {
                pool: "tank".into(),
                guid: "1234567".into(),
                host: "truenas".into(),
                txg: 4,
            }
        );
        let newer = ZfsLabel {
            host: "proxmox".into(),
            txg: 9,
            ..label.clone()
        };
        let mut labels = BTreeMap::from([("sda1".into(), newer), ("sdb1".into(), label)]);
        name_last_hosts(&mut labels);
        assert!(labels.values().all(|l| l.host == "proxmox"));
        let devices = parse_zpool_devices(
            "tank\t7.50G\t1M\t-\n\tmirror-0\t7.50G\t1M\n\t/dev/vdb1\t-\t-\n\t/dev/vdc1\t-\t-\ncache\t-\t-\n\t/dev/vdd1\t-\t-\n/dev/vde1\t-\t-\nfast\t1G\n\t/dev/nvme0n1p1\t-\n",
        );
        assert_eq!(devices["vdb1"], "tank");
        assert_eq!(devices["vdc1"], "tank");
        assert_eq!(devices["vdd1"], "tank");
        assert_eq!(devices["vde1"], "tank");
        assert_eq!(devices["nvme0n1p1"], "fast");
        assert!(!devices.contains_key("mirror-0"));
    }

    #[test]
    fn parity_needs_data_disks_no_larger_than_itself() {
        let context = Context::default();
        // Shaped like parity, but no Unraid data disk: unknown.
        let alone = [disk("sda", 4 * TB, vec![part("sda1", 64, "")])];
        assert!(matches!(
            classify_all(&alone, &context)[0],
            DiskRole::Unknown { .. }
        ));
        // Smaller than a data disk: not parity.
        let small = [
            disk("sda", 2 * TB, vec![part("sda1", 64, "")]),
            disk("sdb", 4 * TB, vec![part("sdb1", 64, "xfs")]),
        ];
        assert!(matches!(
            classify_all(&small, &context)[0],
            DiskRole::Unknown { .. }
        ));
    }
}
