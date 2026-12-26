//! Storage: disks and what is on them, pools, imports, shares and snapshots.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Disk;

/// What a disk holds, as the inventory classifies it. Only `empty` disks can
/// be used for a new pool; everything else is shown and never written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DiskRole {
    /// No partitions and no file system signature.
    Empty,
    /// Holds the running system (root, boot or swap).
    System,
    /// A member of a pool this server manages.
    Pool { pool: String },
    /// Was a member of this pool until it was replaced. It may hold files the
    /// pool doesn't have.
    Replaced {
        pool: String,
        /// It was used without the pool's other disk, and has changes the
        /// pool doesn't have.
        #[serde(default)]
        changed: bool,
    },
    /// Given to a VM, itself or with its controller: only the VM uses it.
    Vm {
        vm: String,
        /// The pool with the VM's files.
        pool: String,
        /// The VM's settings can't be read now, so the disk can't be taken
        /// out of it there.
        away: bool,
    },
    /// Was being copied to for a replacement in this pool that stopped. It
    /// can be used for another try, or erased.
    Unfinished { pool: String },
    /// A member of a ZFS pool this server does not manage, such as one from
    /// TrueNAS or Proxmox.
    #[serde(rename_all = "camelCase")]
    ZfsMember {
        pool: String,
        guid: String,
        /// The host that last imported the pool, from its label.
        last_host: String,
    },
    /// An Unraid array data disk: one XFS or btrfs partition at sector 64
    /// (or one the Unraid flash drive lists). An encrypted one is a LUKS
    /// partition: its file system is known once it is unlocked.
    #[serde(rename_all = "camelCase")]
    UnraidData {
        filesystem: String,
        #[serde(default)]
        encrypted: bool,
        /// Unlocked: `read-only` or `read-write`; empty while locked.
        #[serde(default)]
        unlocked: String,
    },
    /// Probably an Unraid parity disk: a partition at sector 64 with no file
    /// system, at least as large as every Unraid data disk. Never written.
    UnraidParity,
    /// An encrypted Btrfs disk that the Unraid flash drive names as one of its
    /// pools outside the array, usually the cache.
    #[serde(rename_all = "camelCase")]
    UnraidCache {
        /// Unraid's name for the pool.
        pool: String,
        /// The Btrfs file system's UUID, as Unraid noted it.
        uuid: String,
        /// As in `unraidData`.
        unlocked: String,
    },
    /// The Unraid boot flash drive with its configuration.
    #[serde(rename_all = "camelCase")]
    UnraidFlash {
        server_name: String,
        shares: Vec<String>,
        /// The array's data disks as its configuration names them
        /// (`MODEL_SERIAL`).
        #[serde(default)]
        array_disks: Vec<String>,
        /// Its parity disks, the same way.
        #[serde(default)]
        parity_disks: Vec<String>,
        /// Shares that may have some of their files on a cache disk.
        #[serde(default)]
        cached_shares: Vec<String>,
    },
    /// A Proxmox LVM volume group with a thin pool.
    #[serde(rename_all = "camelCase")]
    ProxmoxLvmThin { volume_group: String },
    /// An ordinary file system, such as a single ext4 or NTFS disk.
    #[serde(rename_all = "camelCase")]
    PlainData { filesystem: String, label: String },
    /// Mounted or otherwise in use outside the server's pools; never
    /// offered for erasing.
    InUse { reason: String },
    /// Anything else, or ambiguous.
    Unknown { reason: String },
}

/// A disk with what is on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct StorageDisk {
    pub disk: Disk,
    pub role: DiskRole,
    /// The stable device path plans use, under `/dev/disk/by-id`.
    pub by_id: String,
    /// Another block device has the same identity (a second NVMe namespace
    /// without its own id, or a second path to the same disk): the disk is
    /// never erased or put in a pool.
    #[serde(default)]
    pub identity_shared: bool,
    /// It doesn't answer requests, so what is on it is not known.
    #[serde(default)]
    pub silent: bool,
}

/// The file system a pool uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum PoolKind {
    Zfs,
    Btrfs,
    /// An adopted array (from Unraid): independent disks, each with its own
    /// file system, merged into one view by mergerfs.
    Array,
}

/// A pool's redundancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum PoolLayout {
    /// One disk, no redundancy.
    Single,
    /// Every disk holds a full copy (ZFS mirror, btrfs RAID1).
    Mirror,
    /// ZFS RAIDZ with one parity disk.
    Raidz1,
    /// ZFS RAIDZ with two parity disks.
    Raidz2,
    /// An array's independent disks without parity: a failed disk loses its
    /// files.
    Independent,
    /// An array's independent disks with one SnapRAID parity disk.
    Snapraid,
}

/// Why a mirror whose disks are all connected isn't healthy yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum SecondCopy {
    /// The disks that stayed are read before one that was away is changed.
    Checking,
    /// A disk that is new or was away is being brought up to date.
    Updating,
    /// The check found something it couldn't correct, or didn't finish.
    Failed,
    /// A disk that stayed has errors, so the one that was away wasn't changed.
    Damaged,
    /// A disk that was away was used alone, so the pool doesn't use it.
    Changed,
}

/// A file system or subvolume inside a pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Dataset {
    /// `pool/name`.
    pub name: String,
    pub path: String,
    #[ts(type = "number")]
    pub used_bytes: u64,
    pub snapshot_policy: SnapshotPolicy,
}

/// What is known of a pool that may hold an older state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct OlderState {
    /// When its files last changed, once it is open.
    #[ts(type = "number | null")]
    pub last_change: Option<i64>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitCopies>,
}

/// The disks of a closed pool that may each have files the others lack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct SplitCopies {
    pub disks: Vec<SplitCopy>,
    /// The disk whose files are shown when the pool is open read-only.
    pub shown: String,
    /// Without these disks the pool opens with the others. Empty if none will
    /// do.
    pub disconnect: Vec<String>,
    /// Whether they were changed separately. Otherwise it can't be told.
    pub certain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct SplitCopy {
    pub disk: String,
    #[ts(type = "number | null")]
    pub last_used: Option<i64>,
}

/// A pool this server manages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Pool {
    pub name: String,
    pub kind: PoolKind,
    pub layout: PoolLayout,
    /// `online`, `degraded`, `faulted`, ... as the file system reports it.
    pub health: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub used_bytes: u64,
    pub path: String,
    /// Disk ids.
    pub disks: Vec<String>,
    pub datasets: Vec<Dataset>,
    /// For an array: its parity.
    #[serde(default)]
    pub parity: Option<ArrayParity>,
    /// Scheduled checks and their last results.
    #[serde(default)]
    pub checks: Vec<PoolCheck>,
    /// Member disks that are missing or failed and can be replaced.
    #[serde(default)]
    pub replaceable: Vec<String>,
    /// The member that returned errors, or whose check was interrupted, and may
    /// lack a good copy of something. The others must stay until it is
    /// replaced or a full check finds nothing.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unproven_disk: Option<String>,
    /// A mirror with a missing disk whose other disk was away or failed
    /// before, so it may hold an older state.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older: Option<OlderState>,
    /// A disk of another server that is used as it is.
    #[serde(default)]
    pub adopted: bool,
    /// Whether everyone with access was let change files on it, which can be
    /// undone.
    #[serde(default)]
    pub files_opened: bool,
    /// Whether a disk's replacement was started and never finished.
    #[serde(default)]
    pub replace_interrupted: bool,
    /// How many files could not be brought back when an array's disk was
    /// replaced, until somebody dismisses the list.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_restored: Option<u64>,
    /// How many files are gone from each disk of an array, by disk id, when
    /// that is so many that its parity update waits for somebody to decide.
    #[ts(optional, type = "Record<string, number>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_files: Option<std::collections::BTreeMap<String, u64>>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_copy: Option<SecondCopy>,
    /// Minimum replacement size in bytes for each replaceable member, keyed by disk id.
    #[ts(optional, type = "Record<string, number>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaceable_min_bytes: Option<std::collections::BTreeMap<String, u64>>,
    /// ZFS: how the pool is built, by role; empty for other kinds.
    #[serde(default)]
    pub vdevs: Vec<PoolVdev>,
    /// ZFS: a resilver or RAIDZ expansion running now, as ZFS words it.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// At-rest encryption enabled at creation (ZFS native or Btrfs LUKS2).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<bool>,
    /// Whether TPM2 automatic boot unlock is configured for this pool.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tpm_auto_unlock: Option<bool>,
    /// True while an encrypted pool is locked and fenced from consumers.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// Machine-readable reason why the pool is locked (`manual-unlock-required`,
    /// `tpm-refused`, `missing-member`, `envelope-missing`, `envelope-corrupt`,
    /// `mount-failed`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
}

/// One part of a ZFS pool: a group of disks with a role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct PoolVdev {
    /// `data`, `special` (metadata and small files), `cache` (read cache),
    /// `log` or `spare`.
    pub role: String,
    /// `mirror`, `raidz1`, `raidz2`, `raidz3` or `disk` (one disk alone).
    pub kind: String,
    /// ZFS's name for it, such as `raidz1-0`, or the disk's path.
    pub name: String,
    /// Member disks, as `/dev/disk/by-id` paths.
    pub disks: Vec<String>,
}

/// An adopted array's parity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ArrayParity {
    /// `none` (unprotected) or `snapraid`.
    pub mode: String,
    /// The parity disk: SnapRAID's, or with `none` the array's old parity
    /// disk, left as it was and offered for SnapRAID.
    pub disk: Option<String>,
    /// When parity was last brought up to date (Unix seconds); `None` until
    /// it was computed once.
    #[ts(type = "number | null")]
    pub last_sync: Option<i64>,
    /// The array's data disks are encrypted.
    #[serde(default)]
    pub encrypted: bool,
}

/// A scheduled check of a pool: a scrub, or a SnapRAID sync or scrub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct PoolCheck {
    /// `scrub` or `sync`.
    pub kind: String,
    /// `daily`, `weekly`, `monthly` or `off`.
    pub schedule: String,
    pub running: bool,
    #[ts(type = "number | null")]
    pub last_started: Option<i64>,
    #[ts(type = "number | null")]
    pub last_finished: Option<i64>,
    /// `ok`, `repaired` (errors found and fixed) or `failed`; absent before
    /// the first run.
    pub last_result: Option<String>,
    /// What the last run reported, such as the errors it found.
    #[serde(default)]
    pub detail: String,
    #[ts(type = "number | null")]
    pub next_due: Option<i64>,
}

/// A disk an Unraid array's configuration names that is not usable here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct MissingDisk {
    /// The disk as the configuration names it (`MODEL_SERIAL`).
    pub name: String,
    /// `missing` (not connected), `zfs`, `reiserfs` or `unrecognised`.
    pub reason: String,
    /// What was found instead, such as the file system.
    #[serde(default)]
    pub detail: String,
    /// A parity disk: missing, it doesn't stop an adoption, which never
    /// opens parity.
    #[serde(default)]
    pub parity: bool,
}

/// What an import brings in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ImportKind {
    ZfsPool,
    UnraidArray,
    /// An encrypted cache disk of an Unraid server.
    UnraidCache,
    /// A Proxmox LVM volume group with a thin pool: its volumes (the host's
    /// root, containers' and VMs' disks) are shown read-only.
    LvmVolumeGroup,
}

/// Something to know about an import candidate. The UI words it from `id`;
/// `value` fills in a name or ZFS's own status text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ImportNote {
    /// `last-used-by`, `parity-untouched`, `flash-shares`, `incomplete`,
    /// `pool-state`, `unsupported-features`, `name-taken`, `imported-as`,
    /// `lvm-name-shared` or `zfs-status`.
    pub id: String,
    #[serde(default)]
    pub value: String,
}

impl ImportNote {
    pub fn new(id: &str, value: impl Into<String>) -> Self {
        Self {
            id: id.to_owned(),
            value: value.into(),
        }
    }
}

/// Storage from another system that can be shown read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ImportCandidate {
    /// `zfs-<guid>` or `unraid`.
    pub id: String,
    pub kind: ImportKind,
    pub name: String,
    /// The pool name it is imported under now, or a free one to suggest.
    /// Empty for an LVM volume group, which becomes no pool.
    #[serde(default)]
    pub import_name: String,
    /// Data disk ids.
    pub disks: Vec<String>,
    /// Disks that are part of it but are never touched (Unraid parity).
    pub untouched_disks: Vec<String>,
    /// False when it cannot be imported here; `notes` says why.
    pub importable: bool,
    pub notes: Vec<ImportNote>,
    /// Shown read-only right now.
    pub imported: bool,
    /// Shares exposed while imported.
    pub shares: Vec<String>,
    /// Disks the array's configuration names that are missing or not
    /// recognised: importing shows only the rest, adopting is refused.
    #[serde(default)]
    pub missing: Vec<MissingDisk>,
    /// Some data disks are encrypted.
    #[serde(default)]
    pub encrypted: bool,
    /// How the encrypted disks are unlocked: empty (locked), `read-only` or
    /// `read-write`.
    #[serde(default)]
    pub unlocked: String,
    /// While imported: encrypted ZFS datasets still waiting for their key.
    #[serde(default)]
    pub locked_datasets: Vec<LockedDataset>,
}

/// An encrypted ZFS dataset (an encryption root) whose key isn't loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct LockedDataset {
    pub name: String,
    /// `passphrase`, `hex` or `raw`.
    pub key_format: String,
    /// Encrypted datasets below it that its key unlocks too.
    #[serde(default)]
    pub children: u32,
}

/// How much a user may do on a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum ShareLevel {
    Read,
    Write,
}

/// What a user's own entry on a share grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum AccessLevel {
    /// Keeps the user out, whatever their groups grant.
    None,
    Read,
    Write,
}

/// One user's own entry on a share. It wins over their groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ShareAccess {
    pub user: String,
    pub level: AccessLevel,
}

/// What a share grants every member of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct GroupAccess {
    /// The group's id.
    pub group: String,
    pub level: ShareLevel,
}

/// A group of users. Membership grants access to shares and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ShareGroup {
    /// Stays the same when the group is renamed and is never reused.
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
}

/// Where a user's access to a share comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AccessReason {
    /// Neither the user nor a group of theirs is listed.
    Unlisted,
    /// The user's own entry.
    Direct,
    /// The groups that grant the effective level, by name.
    Groups { groups: Vec<String> },
    /// The share is open to everyone.
    Public,
}

/// What one user may do on a share, after groups and their own entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct EffectiveAccess {
    pub user: String,
    pub level: AccessLevel,
    pub reason: AccessReason,
}

/// A network (SMB) share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Share {
    pub name: String,
    pub path: String,
    /// The dataset it shares, or the import it comes from.
    pub source: String,
    /// Shares of imported storage are always read-only.
    pub read_only: bool,
    pub access: Vec<ShareAccess>,
    #[serde(default)]
    pub groups: Vec<GroupAccess>,
    /// Every server account's resulting access.
    #[serde(default)]
    pub effective: Vec<EffectiveAccess>,
    /// Also exported over NFS.
    #[serde(default)]
    pub nfs: Option<NfsExport>,
    /// A Time Machine backup destination for Macs.
    #[serde(default)]
    pub time_machine: Option<TimeMachine>,
    /// What anyone on the network may do without a password on a public
    /// share; none for a restricted share, where everyone must sign in.
    #[serde(default)]
    pub guest: Option<ShareLevel>,
    #[serde(default = "previous_versions_default")]
    pub previous_versions: bool,
    #[serde(default)]
    pub recycle_days: u16,
}

fn previous_versions_default() -> bool {
    true
}

/// A share's Time Machine settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct TimeMachine {
    /// The most the backups may use; none for no limit.
    #[ts(type = "number | null")]
    pub max_bytes: Option<u64>,
}

/// A share's NFS export (NFSv4). NFS has no passwords: the listed addresses
/// may use it, every client user acts as an anonymous member of the shares
/// group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct NfsExport {
    /// Addresses or networks (`192.168.1.0/24`) that may mount it.
    pub clients: Vec<String>,
    pub read_only: bool,
}

/// How many automatic snapshots of each kind a dataset keeps. Zero turns
/// that kind off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotPolicy {
    pub hourly: u32,
    pub daily: u32,
    pub weekly: u32,
    pub monthly: u32,
}

/// A snapshot of a dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub dataset: String,
    pub name: String,
    /// Unix seconds.
    #[ts(type = "number")]
    pub created_at: i64,
    /// Taken by the schedule (and removed by it when it expires).
    pub automatic: bool,
}

/// A snapshot with its referenced size when the filesystem tracks it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSize {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    pub referenced_bytes: Option<u64>,
}

/// `GET /api/v1/storage`: everything the storage pages show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct StorageOverview {
    pub disks: Vec<StorageDisk>,
    pub pools: Vec<Pool>,
    pub imports: Vec<ImportCandidate>,
    pub shares: Vec<Share>,
    #[serde(default)]
    pub groups: Vec<ShareGroup>,
    /// The dataset holding paired devices' backups, once set up.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backups: Option<String>,
    #[serde(default)]
    pub multichannel: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_started: Option<NotStarted>,
}

/// Apps and VMs that didn't start after their pool opened, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct NotStarted {
    #[ts(type = "number")]
    pub at: i64,
    pub names: Vec<String>,
}

/// Where a privileged operation is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum OperationState {
    Planned,
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Uncertain,
}

/// `POST /api/v1/operations`: plan a change for review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct OperationRequest {
    pub operation: String,
    #[ts(type = "Record<string, unknown>")]
    pub params: serde_json::Value,
}

/// `POST /api/v1/operations/{id}/submit`: run the reviewed plan.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct OperationSubmit {
    pub plan_sha256: String,
    /// The administrator's password, when the operation needs it.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm_pool_warning: Option<String>,
}

/// A planned or running change, as the root service records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub id: String,
    pub operation: String,
    pub state: OperationState,
    /// Everything the change will do, for review.
    #[ts(type = "Record<string, unknown>")]
    pub plan: serde_json::Value,
    pub plan_sha256: String,
    /// Submitting it needs the administrator's password.
    #[ts(optional, as = "Option<bool>")]
    #[serde(default)]
    pub needs_password: bool,
    /// The last progress step while it runs.
    pub progress: String,
    /// What it did, once completed.
    #[ts(type = "unknown")]
    pub result: serde_json::Value,
    /// A stable error code (and detail) when it failed or is uncertain.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `POST /api/v1/accounts`: an administrator adds an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AccountCreate {
    pub name: String,
    pub password: String,
    pub role: crate::Role,
}

/// `GET /api/v1/settings`: server-wide settings for administrators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_config_backup_at: Option<i64>,
    /// The IANA time zone snapshot schedules follow, such as `Europe/Dublin`.
    pub time_zone: String,
    /// Every zone the server can use.
    pub time_zones: Vec<String>,
    /// How the server booted.
    #[serde(default)]
    pub boot_security: BootSecurity,
}

/// How the server boots and what protects its disk. Each field is absent
/// when unknown (an older system service, or a server installed without it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct BootSecurity {
    /// Whether the firmware enforced Secure Boot on this start.
    pub secure_boot: Option<bool>,
    /// The kernel's lockdown mode: `none`, `integrity` or `confidentiality`.
    pub lockdown: Option<String>,
    /// `luks2` when the system partition is encrypted.
    #[serde(default)]
    pub encryption: Option<String>,
    /// Whether the server has a TPM.
    #[serde(default)]
    pub tpm: Option<bool>,
    /// What the TPM unlocks: `sealed` (bound to the boot chain and this
    /// server's signed kernel images), `first-start` (sealed on the next
    /// start), `custom` or `none`.
    #[serde(default)]
    pub tpm_unlock: Option<String>,
    /// Whether the disk has a recovery key.
    #[serde(default)]
    pub recovery_key: Option<bool>,
    /// When the recovery key was made, in Unix seconds.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub recovery_key_made: Option<u64>,
    /// When the recovery key last opened the disk in a check.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub recovery_key_checked: Option<u64>,
    /// The owner certificate's SHA-1 fingerprint, as the MOK manager shows it.
    #[serde(default)]
    pub owner_certificate_sha1: Option<String>,
}

/// `POST /api/v1/settings/tpm`: bind the TPM to this start, unlocking with
/// the disk's recovery key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct TpmBindRequest {
    pub recovery_key: String,
}

impl std::fmt::Debug for TpmBindRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TpmBindRequest { .. }")
    }
}

/// `POST /api/v1/settings/recovery-key/prepare`: make a new recovery key.
/// The current key is needed only when the TPM doesn't open the disk.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryKeyPrepareRequest {
    pub password: String,
    #[serde(default)]
    pub recovery_key: String,
}

/// `POST /api/v1/settings/recovery-key/replace`: the end of the new key, as a
/// sign that a copy exists.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryKeyReplaceRequest {
    pub last_groups: String,
}

/// `PUT /api/v1/settings/time-zone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct TimeZoneRequest {
    pub time_zone: String,
}

/// `POST /api/v1/accounts/{name}/share-password`: set the share password,
/// or generate one when `password` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct SharePasswordRequest {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// The generated share password, shown once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct SharePasswordReply {
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<String>,
}

/// `POST /api/v1/accounts/{name}/password`: an administrator sets a password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AccountPassword {
    pub password: String,
    /// Also removes the account's paired devices, API keys and SSH keys in
    /// sandboxes.
    #[serde(default)]
    pub end_access: bool,
}
