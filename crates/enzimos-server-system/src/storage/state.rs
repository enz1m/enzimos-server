//! What the server remembers about storage it manages: its pools, shares and
//! snapshot policies (durable), and what is imported right now (runtime).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use enzimos_server_protocol::{
    GroupAccess, PoolKind, PoolLayout, ShareAccess, ShareGroup, SnapshotPolicy, StorageDisk,
};
use serde::{Deserialize, Serialize};

use crate::operation::Refusal;

/// One LUKS2-encrypted member partition of a Btrfs pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LuksMember {
    pub id: String,
    pub by_id: String,
    pub luks_uuid: String,
    pub mapper: String,
}

/// The disks one VM is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VmDisks {
    pub uuid: String,
    pub devices: Vec<enzimos_server_protocol::VmPci>,
    pub vm: String,
    /// The pool with the VM's files.
    pub pool: String,
    /// Ids of disks given by themselves.
    pub disks: BTreeSet<String>,
    /// Addresses of the PCI devices it is given.
    pub pci: BTreeSet<String>,
    /// Ids of the disks last seen behind those.
    pub behind: BTreeSet<String>,
    /// Retain absent drives only while their own controller is assigned.
    pub by_controller: BTreeMap<String, BTreeSet<String>>,
    /// Persistent USB selectors and all disk IDs seen for each selector.
    pub usb: BTreeMap<String, BTreeSet<String>>,
}

/// A pool created here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPool {
    pub name: String,
    pub kind: PoolKind,
    pub layout: PoolLayout,
    /// Disk ids, as planned.
    pub disks: Vec<String>,
    /// The btrfs file system UUID; empty for ZFS.
    #[serde(default)]
    pub uuid: String,
    /// Datasets created here, as `pool/name` (btrfs subvolumes).
    #[serde(default)]
    pub datasets: Vec<String>,
    /// For an adopted array: its disks and parity.
    #[serde(default)]
    pub array: Option<ArrayConfig>,
    /// At-rest encryption enabled on creation (ZFS native or Btrfs LUKS2).
    #[serde(default)]
    pub encrypted: bool,
    /// TPM2 automatic unlock bound to PCR 7 + signed PCR 11.
    #[serde(default)]
    pub tpm_auto_unlock: bool,
    /// Immutable ZFS pool GUID (decimal) for encrypted ZFS pools.
    #[serde(default)]
    pub pool_guid: String,
    /// LUKS2 member mappings for encrypted Btrfs pools.
    #[serde(default)]
    pub luks_members: Vec<LuksMember>,
}

impl ManagedPool {
    /// Whether this is an Unraid cache disk used as it is. Its encryption is on
    /// a partition; pools made here encrypt whole disks.
    pub fn is_adopted_cache(&self) -> bool {
        self.luks_members
            .iter()
            .any(|m| m.by_id.ends_with("-part1"))
    }
}

/// An adopted array: independent data disks, merged by mergerfs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrayConfig {
    /// Where it came from: `unraid`.
    pub source: String,
    pub disks: Vec<ArrayDisk>,
    /// `none` or `snapraid`.
    pub parity_mode: String,
    /// With `none`, the old parity disk, never opened until a parity mode is
    /// chosen; with `snapraid`, SnapRAID's parity disk.
    pub parity_disk: Option<ArrayDisk>,
}

/// One disk of an array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrayDisk {
    pub id: String,
    pub by_id: String,
    /// `xfs` or `btrfs`; empty for an untouched parity disk.
    pub filesystem: String,
    pub size_bytes: u64,
    /// Where its file system is mounted.
    pub mount: String,
    /// LUKS-encrypted: its file system is in the mapping `mapper`.
    #[serde(default)]
    pub encrypted: bool,
    /// How an encrypted disk is unlocked: `passphrase` (the user's Unraid
    /// passphrase) or `keyfile` (a key kept on the passphrase disks, for
    /// disks this server encrypted itself).
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub mapper: String,
}

/// A share as configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareConfig {
    pub name: String,
    pub path: String,
    pub source: String,
    pub read_only: bool,
    pub access: Vec<ShareAccess>,
    #[serde(default)]
    pub groups: Vec<GroupAccess>,
    #[serde(default)]
    pub nfs: Option<enzimos_server_protocol::NfsExport>,
    #[serde(default)]
    pub time_machine: Option<enzimos_server_protocol::TimeMachine>,
    #[serde(default)]
    pub previous_versions: Option<bool>,
    #[serde(default)]
    pub recycle_days: u16,
    /// What anyone on the network may do without a password; none for no
    /// guest access.
    #[serde(default)]
    pub guest: Option<enzimos_server_protocol::ShareLevel>,
}

/// A device missing from an open ZFS pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Away {
    pub pool: String,
    /// The transaction at which the pool was first open without it.
    pub since: u64,
    /// The same for the first time since it last had everything.
    #[serde(default)]
    pub lacks: u64,
    /// When that was.
    #[serde(default)]
    pub time: Option<i64>,
    /// The transaction since which it is in use again. What it missed may not
    /// be complete yet.
    #[serde(default)]
    pub returned: Option<u64>,
    /// The disk it is on, once that came back with changes of its own.
    pub changed: Option<String>,
}

/// The durable part.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Durable {
    pub multichannel: bool,
    pub pools: Vec<ManagedPool>,
    pub shares: Vec<ShareConfig>,
    pub groups: Vec<ShareGroup>,
    /// The highest user ID of a deleted share login. Its files keep it, so
    /// nobody may get it again.
    pub retired_uid: Option<u32>,
    /// Snapshot policy per dataset (`pool/name`).
    pub snapshot_policies: BTreeMap<String, SnapshotPolicy>,
    /// The same for Smart folders, by the IDs of pool and folder
    /// (`pool/folder`). A pool that isn't imported yet keeps its entries.
    pub smart_snapshot_policies: BTreeMap<String, SnapshotPolicy>,
    /// Those from a settings backup whose folder hasn't been seen since.
    pub restored_snapshot_policies: BTreeSet<String>,
    /// The dataset holding paired devices' backups, once set up.
    pub backups: Option<String>,
    /// Scheduled checks by `pool/kind` (`tank/scrub`, `tower/sync`).
    pub checks: BTreeMap<String, CheckRecord>,
    /// SMART self-test schedules and temperature limits.
    pub smart: SmartSettings,
    /// When each disk last started a scheduled SMART test, by disk id and
    /// kind (`wwn-…/short`).
    pub smart_tests: BTreeMap<String, i64>,
    /// The power button and disk spin-down.
    pub power: PowerSettings,
    /// Disks that were replaced in a btrfs pool, by disk id. Connected
    /// again, one still carries the pool's file system id.
    pub replaced_disks: BTreeMap<String, String>,
    /// Replacements in btrfs mirrors that haven't finished, by the new
    /// disk's id.
    pub replacements: BTreeMap<String, super::mirror::Replacement>,
    /// Mirrors that were open with a disk missing: some data may have one
    /// copy.
    pub one_copy: BTreeSet<String>,
    /// Members of btrfs mirrors that returned errors, were away while the
    /// pool was in use, or whose check after a replacement was interrupted,
    /// by disk id, with the pool. One may lack a
    /// good copy of something until a full check finds nothing.
    pub unproven: BTreeMap<String, String>,
    /// Devices missing from open ZFS pools, by their ZFS id.
    pub away: BTreeMap<String, Away>,
    /// How many files a replaced disk of an array lacks, by pool. The list is
    /// in its own file.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub not_restored: BTreeMap<String, u64>,
    /// Arrays whose parity update waits because so many files are gone: how
    /// many, by pool and disk id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gone_files: BTreeMap<String, BTreeMap<String, u64>>,
    /// What was stopped to close a pool, by pool.
    pub stopped: BTreeMap<String, super::mirror::Stopped>,
    /// What VMs are given. Kept here because a VM's own settings can't be
    /// read while its pool is locked or away.
    #[serde(skip_serializing)]
    pub vm_disks: Vec<VmDisks>,
    /// Missing on upgrade until we have enumerated every legacy VM home.
    pub pending_vm_pools: Option<BTreeSet<String>>,
}

impl Durable {
    /// The attempts to replace a disk of an array that haven't ended well yet,
    /// by new disk: what was on the old one isn't all back.
    pub fn rebuilding_array(&self, pool: &str) -> Vec<(&String, &super::mirror::Replacement)> {
        let array = |p: &&ManagedPool| p.name == pool && p.kind == PoolKind::Array;
        let Some(managed) = self.pools.iter().find(array) else {
            return Vec::new();
        };
        self.replacements
            .iter()
            .filter(|(_, r)| r.pool == pool && managed.disks.contains(&r.old))
            .collect()
    }

    /// The VMs that are given the disk `id`, itself or with one of the PCI
    /// devices at `controllers`.
    pub fn vms_of<'a>(
        &'a self,
        id: &'a str,
        controllers: &'a BTreeSet<String>,
    ) -> impl Iterator<Item = &'a VmDisks> {
        self.vm_disks.iter().filter(move |v| {
            v.disks.contains(id)
                || v.behind.contains(id)
                || !v.pci.is_disjoint(controllers)
                || v.usb
                    .iter()
                    .any(|(key, ids)| controllers.contains(key) || ids.contains(id))
        })
    }

    /// Whether a VM is given this disk. The disk's role doesn't say it for a
    /// member of a Smart Pool, which stays in use there.
    pub fn is_given_to_vm(&self, disk: &StorageDisk) -> bool {
        let Ok(controllers) = self.controllers(&disk.disk.name) else {
            return true;
        };
        self.vms_of(&disk.disk.id, &controllers).next().is_some()
    }

    pub(crate) fn require_vm_scan(&self) -> Result<(), Refusal> {
        if self.pending_vm_pools.is_none()
            && (super::inventory::SMART.get().is_some()
                || self.pools.iter().any(|p| p.kind != PoolKind::Array))
        {
            return Err(Refusal(
                "vm-scan-incomplete",
                "The server is still checking which disks belong to virtual machines.".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn vm_warning(&self) -> Result<Option<String>, Refusal> {
        self.require_vm_scan()?;
        let Some(names) = self.pending_vm_pools.as_ref().filter(|n| !n.is_empty()) else {
            return Ok(None);
        };
        if let Some(name) = names.iter().find(|p| super::pool_mounted(p)) {
            return Err(Refusal(
                "vm-scan-incomplete",
                format!("Check the VM settings on {name} and wait for the disk scan to finish."),
            ));
        }
        Ok(Some(format!(
            "I understand that a VM on an unavailable pool ({}) may use this disk and its files could be lost.",
            names.iter().cloned().collect::<Vec<_>>().join(", ")
        )))
    }

    pub(crate) fn check_vm_warning(&self, reviewed: &serde_json::Value) -> Result<(), Refusal> {
        if let Some(warning) = self.vm_warning()?
            && reviewed.as_str() != Some(&warning)
        {
            return Err(Refusal("plan-stale", warning));
        }
        Ok(())
    }

    pub(super) fn refuse_vm_disk(&self, disk: &StorageDisk) -> Result<(), Refusal> {
        // A recorded member can be repaired even during the first scan.
        // For new uses wait for that scan, never for a locked pool to open.
        if !matches!(disk.role, enzimos_server_protocol::DiskRole::Pool { .. }) {
            self.require_vm_scan()?;
        }
        if self.is_given_to_vm(disk) {
            return Err(Refusal(
                "disk-not-empty",
                "This disk belongs to a virtual machine. Remove it there first.".into(),
            ));
        }
        Ok(())
    }

    /// Match even a USB drive first connected while its VM is stopped.
    pub fn controllers(&self, disk: &str) -> Result<BTreeSet<String>, Refusal> {
        crate::vms::disks::controllers(&self.vm_disks, disk)
    }

    /// Forgets what a disk was before it is erased.
    pub fn disk_erased(&mut self, id: &str) {
        self.replaced_disks.remove(id);
        // An array stays closed until its files are back on some disk.
        let waits = self.replacements.get(id).is_some_and(|r| {
            let attempts = self.rebuilding_array(&r.pool);
            attempts.iter().any(|(new, _)| *new == id)
        });
        if !waits {
            self.replacements.remove(id);
        }
        self.unproven.remove(id);
        self.away.retain(|_, a| a.changed.as_deref() != Some(id));
    }

    /// The disk of a pool that may lack a good copy of something.
    pub fn unproven_disk<'a>(&self, pool: &'a ManagedPool) -> Option<&'a String> {
        self.unproven_disks(pool).next()
    }

    pub fn unproven_disks<'a>(&self, pool: &'a ManagedPool) -> impl Iterator<Item = &'a String> {
        pool.disks
            .iter()
            .filter(|d| self.unproven.get(*d) == Some(&pool.name))
    }
}

/// What the power button does, and when idle spinning disks spin down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerSettings {
    /// `poweroff`, `reboot` or `ignore`.
    pub button: String,
    /// Minutes idle before a spinning disk spins down; 0 for never.
    pub spin_down_minutes: u32,
    /// Per-disk minutes by disk id, over the default.
    pub disks: BTreeMap<String, u32>,
}

impl Default for PowerSettings {
    fn default() -> Self {
        Self {
            button: "poweroff".into(),
            spin_down_minutes: 0,
            disks: BTreeMap::new(),
        }
    }
}

/// SMART self-test schedules and temperature limits, in °C.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SmartSettings {
    /// `daily`, `weekly`, `monthly` or `off`.
    pub short: String,
    pub long: String,
    pub hdd_warning: u8,
    pub hdd_critical: u8,
    pub ssd_warning: u8,
    pub ssd_critical: u8,
}

impl Default for SmartSettings {
    fn default() -> Self {
        Self {
            short: "weekly".into(),
            long: "monthly".into(),
            hdd_warning: 45,
            hdd_critical: 55,
            ssd_warning: 60,
            ssd_critical: 70,
        }
    }
}

/// A scheduled check's settings and last run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckRecord {
    /// `daily`, `weekly`, `monthly` or `off`; empty for the default.
    pub schedule: String,
    /// When the schedule first saw this check: the first run is one interval
    /// later.
    pub first_seen: i64,
    pub last_started: Option<i64>,
    pub last_finished: Option<i64>,
    /// When it last finished without failing.
    pub last_ok: Option<i64>,
    /// `ok`, `repaired` or `failed`.
    pub last_result: Option<String>,
    pub detail: String,
}

/// One import that is mounted right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveImport {
    pub id: String,
    /// ZFS pool name, or empty for Unraid.
    #[serde(default)]
    pub zfs_pool: String,
    /// The name the ZFS pool has on its disks, when imported under another.
    #[serde(default)]
    pub zfs_original: String,
    /// Mount points, innermost last; released in reverse.
    pub mounts: Vec<String>,
    /// Read-only loop devices over volumes with a partition table.
    #[serde(default)]
    pub loops: Vec<String>,
    /// An LVM volume group activated for the import.
    #[serde(default)]
    pub volume_group: String,
    /// Who may read its shares.
    #[serde(default)]
    pub readers: Vec<String>,
    /// Encrypted ZFS datasets whose keys aren't loaded.
    #[serde(default)]
    pub locked: Vec<enzimos_server_protocol::LockedDataset>,
    /// Read-only shares exposed from it.
    pub shares: Vec<ShareConfig>,
}

/// The runtime part: cleared by a reboot because it lives under `/run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Runtime {
    pub imports: Vec<ActiveImport>,
    /// Encrypted pools currently locked and fenced from consumers: `pool_name -> reason`.
    #[serde(default)]
    pub locked_pools: BTreeMap<String, String>,
    /// When files on a pool that is open read-only last changed.
    #[serde(default)]
    pub last_change: BTreeMap<String, i64>,
    /// Pools whose disks may each have files the others lack.
    #[serde(default)]
    pub split: BTreeMap<String, enzimos_server_protocol::SplitCopies>,
    #[serde(default)]
    pub not_started: Option<enzimos_server_protocol::NotStarted>,
}

/// Both parts, each saved atomically to its own file.
#[derive(Clone)]
pub struct StateFiles {
    durable: PathBuf,
    runtime: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl StateFiles {
    pub fn new(durable: impl Into<PathBuf>, runtime: impl Into<PathBuf>) -> Self {
        Self {
            durable: durable.into(),
            runtime: runtime.into(),
            lock: Arc::default(),
        }
    }

    /// The installed locations.
    pub fn system() -> Self {
        Self::new(
            "/var/lib/enzimos-server-system/storage.json",
            "/run/enzimos-server-system/imports.json",
        )
    }

    pub(crate) fn restore_journal(&self) -> PathBuf {
        self.durable.with_file_name("smart-restores")
    }

    pub(super) fn smart_names(&self) -> PathBuf {
        self.durable.with_file_name("smart-names.json")
    }

    pub(super) fn mounts_dir(&self) -> PathBuf {
        self.durable.with_file_name("mounts")
    }

    pub(crate) fn workloads(&self) -> Durable {
        let mut d = self.durable();
        super::smart_pools::workloads::extend(&mut d.pools);
        d
    }
    pub(crate) fn workloads_checked(&self) -> Result<Durable, Refusal> {
        let mut d = self.durable_checked()?;
        super::smart_pools::workloads::extend(&mut d.pools);
        Ok(d)
    }
    pub fn durable(&self) -> Durable {
        let mut d: Durable = read(&self.durable);
        match self.claims() {
            Ok(Some(claims)) => d.vm_disks = claims,
            Err(_) => d.pending_vm_pools = None,
            _ => {}
        }
        d
    }

    /// The durable state, or a refusal when it exists but can't be read:
    /// for changes that must know every pool and array that owns a disk.
    pub fn durable_checked(&self) -> Result<Durable, Refusal> {
        let mut d: Durable = read_checked(&self.durable)?;
        if let Some(claims) = self.claims()? {
            d.vm_disks = claims;
        }
        Ok(d)
    }

    // Older versions rewrite storage.json, losing the scan marker (so we
    // rescan all homes) but leaving the device identities intact.
    pub(crate) fn claims(&self) -> Result<Option<Vec<VmDisks>>, Refusal> {
        read_checked(&self.durable.with_file_name("vm-claims.json"))
    }

    pub(crate) fn require_unlocked(&self, dataset: &str) -> Result<(), Refusal> {
        let pool = dataset.split('/').next().unwrap_or_default();
        match read_checked::<Runtime>(&self.runtime)?
            .locked_pools
            .get(pool)
        {
            None => Ok(()),
            Some(reason) if reason == super::mirror::READ_ONLY => Err(Refusal(
                "pool-read-only",
                format!(
                    "{pool} is open read-only because a disk is missing. Connect or replace the disk first"
                ),
            )),
            Some(reason) if super::mirror::is_fence(reason) => Err(Refusal(
                "pool-fenced",
                format!("{pool} can't be used right now; Pools says why"),
            )),
            Some(_) => Err(Refusal("pool-locked", format!("Unlock {pool} first"))),
        }
    }

    /// Refuses the pool of `dataset` unless it is unlocked and mounted. Asked
    /// before anything is written to a pool.
    pub(crate) fn require_open(&self, dataset: &str) -> Result<(), Refusal> {
        self.require_unlocked(dataset)?;
        let pool = dataset.split('/').next().unwrap_or_default();
        if super::pool_mounted(pool) {
            return Ok(());
        }
        Err(Refusal(
            "pool-not-mounted",
            format!("{pool} is closed; Pools says why"),
        ))
    }

    pub(crate) fn runtime_checked(&self) -> Result<Runtime, Refusal> {
        read_checked(&self.runtime)
    }

    pub fn runtime(&self) -> Runtime {
        read(&self.runtime)
    }

    /// Reads, changes and saves the durable state under one lock.
    pub fn update_durable<T>(
        &self,
        change: impl FnOnce(&mut Durable) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let _guard = self.lock.lock().expect("state lock");
        // A file that can't be read is never replaced: writing what was
        // understood of it would drop every pool it records.
        let mut state: Durable = read_checked(&self.durable)?;
        let prior = self.claims()?;
        if let Some(claims) = &prior {
            state.vm_disks.clone_from(claims);
        }
        let out = change(&mut state)?;
        if prior.as_ref() != Some(&state.vm_disks) {
            write(
                &self.durable.with_file_name("vm-claims.json"),
                &state.vm_disks,
            )?;
        }
        write(&self.durable, &state)?;
        Ok(out)
    }

    pub fn update_runtime<T>(
        &self,
        change: impl FnOnce(&mut Runtime) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let _guard = self.lock.lock().expect("state lock");
        let mut state = read(&self.runtime);
        let out = change(&mut state)?;
        write(&self.runtime, &state)?;
        Ok(out)
    }
}

fn read<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> T {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            tracing::error!(path = %path.display(), %e, "unreadable state; starting empty");
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// The state at `path`, the defaults when there is none, or a refusal when
/// it exists but can't be read.
pub(super) fn read_checked<T: Default + for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<T, Refusal> {
    let unreadable = |e: String| Refusal("state-unreadable", format!("{}: {e}", path.display()));
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(unreadable(e.to_string())),
    }
}

pub(crate) fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), Refusal> {
    let fail =
        |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", path.display()));
    let dir = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(dir).map_err(fail)?;
    let temporary = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&temporary).map_err(fail)?;
        file.write_all(&serde_json::to_vec_pretty(value).expect("state serializes"))
            .map_err(fail)?;
        file.sync_all().map_err(fail)?;
    }
    std::fs::rename(&temporary, path).map_err(fail)?;
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_state_is_not_read_as_empty_for_changes() {
        let dir = tempfile::tempdir().unwrap();
        let files = StateFiles::new(
            dir.path().join("storage.json"),
            dir.path().join("runtime.json"),
        );
        assert!(files.durable_checked().unwrap().pools.is_empty());
        std::fs::write(dir.path().join("storage.json"), b"{ broken").unwrap();
        let refused = files.durable_checked().unwrap_err();
        assert_eq!(refused.0, "state-unreadable");
        // Nothing overwrites it either.
        let refused = files.update_durable(|_| Ok(())).unwrap_err();
        assert_eq!(refused.0, "state-unreadable");
        assert_eq!(
            std::fs::read(dir.path().join("storage.json")).unwrap(),
            b"{ broken"
        );
    }

    #[test]
    fn legacy_vm_review_is_bound_to_the_unavailable_pools() {
        let mut old: Durable = serde_json::from_value(serde_json::json!({
            "pools": [{"name": "legacy-offline", "kind": PoolKind::Btrfs, "layout": PoolLayout::Single, "disks": []}]
        })).unwrap();
        assert!(old.vm_warning().is_err());
        old.vm_disks.push(VmDisks {
            vm: "desk".into(),
            pool: "fast".into(),
            disks: BTreeSet::from(["ssd".into()]),
            ..Default::default()
        });
        old.pending_vm_pools = Some(BTreeSet::from(["legacy-offline".into()]));
        assert!(old.vms_of("ssd", &BTreeSet::new()).next().is_some());
        let warning = old.vm_warning().unwrap().unwrap();
        assert!(warning.contains("legacy-offline"));
        assert!(old.check_vm_warning(&serde_json::Value::Null).is_err());
        let reviewed = serde_json::Value::String(warning);
        old.check_vm_warning(&reviewed).unwrap();
        old.pending_vm_pools
            .as_mut()
            .unwrap()
            .insert("second-offline".into());
        assert!(old.check_vm_warning(&reviewed).is_err());
        old.pending_vm_pools.as_mut().unwrap().clear();
        assert_eq!(old.vm_warning().unwrap(), None);
    }

    #[test]
    fn round_trip_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let files = StateFiles::new(
            dir.path().join("a/storage.json"),
            dir.path().join("b/run.json"),
        );
        assert_eq!(files.durable(), Durable::default());
        files
            .update_durable(|s| {
                s.snapshot_policies.insert(
                    "tank/media".into(),
                    SnapshotPolicy {
                        daily: 7,
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(files.durable().snapshot_policies["tank/media"].daily, 7);
        // A refused change saves nothing.
        let refused: Result<(), Refusal> = files.update_durable(|s| {
            s.snapshot_policies.clear();
            Err(Refusal("no", String::new()))
        });
        assert!(refused.is_err());
        assert_eq!(files.durable().snapshot_policies.len(), 1);
    }
}
