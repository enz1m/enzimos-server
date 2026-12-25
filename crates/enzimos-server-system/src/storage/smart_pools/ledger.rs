//! Single serialized host-wide admission ledger across all Smart pools.
//!
//! Tracks both dm-integrity parity slices (open, promised, initializing,
//! replacement, and reserved recovery/overlay mappings) and dedicated per-folder
//! btrfs homes against a share of the server's memory (plan §19.3, B-07).

use super::{Result, Store, require};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Total host-wide dm-integrity mapping ceiling at J=8 MiB (M0a P-16, B-07).
pub const MAX_INTEGRITY_MAPPINGS_8M: usize = 20;

/// Total host-wide dm-integrity mapping ceiling at J=4 MiB (B-07: 24 + 4 overlays = 252 MiB peak).
pub const MAX_INTEGRITY_MAPPINGS_4M: usize = 24;

/// Worst-case recovery/overlay mappings reserved inside the ceiling before
/// selling steady-state parity slices (B-07: 4 overlays for a 4-wide set).
pub const RECOVERY_MAPPING_RESERVE: usize = 4;

/// Conservative initial cap on dedicated per-folder btrfs homes per server.
pub const MAX_DEDICATED_HOMES: usize = 16;

/// Host-wide storage memory budget in MiB (plan §19.3, with 15% safety margin).
/// New folders, caches and mirrors may take an eighth of the memory within
/// these bounds.
pub const HOST_RAM_BUDGET_MIB: u64 = 300;
const MAX_HOST_RAM_BUDGET_MIB: u64 = 960;

/// Measured per-mapping steady/peak RAM estimates from B-07 (MiB).
pub const RAM_PER_8M_MAPPING_MIB: u64 = 13;
pub const RAM_PER_4M_MAPPING_MIB: u64 = 9;
/// Conservative per-dedicated-btrfs-home memory charge (MiB, incl. mount/cache/workers).
pub const RAM_PER_DEDICATED_HOME_MIB: u64 = 4;
/// Empirical transient peak RAM reserve for an active 256 KiB dm-cache attachment
/// during foreground load + cleaner reload (Dell M-C0 C05: 118 MiB peak).
pub const RAM_PER_ACTIVE_CACHE_PEAK_MIB: u64 = 120;
/// Conservative md RAID1 bitmap + mirror overhead per FastMirror / 2-SSD cache mirror (MiB).
pub const RAM_PER_RAID1_OVERHEAD_MIB: u64 = 4;

const LEDGER_PATH: &str = "admission-ledger";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MappingRole {
    Open,
    Promised,
    Initialising,
    Replacement,
    TemporaryRecovery,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MappingEntry {
    pub pool: String,
    pub home_id: String,
    pub role: MappingRole,
    pub journal_mib: u32,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DedicatedHomeEntry {
    pub pool: String,
    pub home_id: String,
    pub folder_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParityObligation {
    pub home_id: String,
    pub journal_mib: u32,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolCoverage {
    pub decision_txid: String,
    pub generation: u64,
    pub parity: Vec<ParityObligation>,
    pub dedicated_homes: Vec<String>,
    #[serde(default)]
    pub fast_mirrors: Vec<String>,
    #[serde(default)]
    pub cache_attachments: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheAttachmentCharge {
    pub pool: String,
    pub home_id: String,
    /// Physical SSD width (1 for 1-SSD WT, 2 for 2-SSD mirrored WT or WB).
    pub width: usize,
    /// Width-derived dm-integrity mapping count: 0 for 1-SSD WT, 2 for 2-SSD WT/WB.
    pub integrity_mappings: usize,
    pub cache_blocks: u64,
    pub journal_mib: u32,
    pub origin_integrity_mappings: usize,
    pub writeback: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorCharge {
    pub pool: String,
    pub home_id: String,
    /// Always 2 (1 per side: SSD side + HDD side).
    pub integrity_mappings: usize,
    pub journal_mib: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdmissionLedger {
    /// Keyed by unique reservation ID (e.g. "{pool}:{home_id}:{role}").
    pub mappings: BTreeMap<String, MappingEntry>,
    /// Keyed by durable home_id.
    pub dedicated_homes: BTreeMap<String, DedicatedHomeEntry>,
    /// M-C: active or pending dm-cache attachments keyed by "{pool}:{home_id}".
    #[serde(default)]
    pub cache_attachments: BTreeMap<String, CacheAttachmentCharge>,
    /// M-C: active or pending FastMirror sets keyed by "{pool}:{home_id}".
    #[serde(default)]
    pub fast_mirrors: BTreeMap<String, FastMirrorCharge>,
    /// Decision-bound obligation coverage per pool (Blocker D).
    #[serde(default)]
    pub pool_coverage: BTreeMap<String, PoolCoverage>,
    /// Pools quarantined from ALL activation/writers (corrupt job or uncovered offline head).
    #[serde(default)]
    pub quarantined_pools: BTreeMap<String, String>,
    /// Pools whose parity sets alone exceeded host cap (Stage A Safe homes remain available!).
    #[serde(default)]
    pub parity_quarantined_pools: BTreeMap<String, String>,
    /// Default journal size in MiB (8 by default; 4 qualified in B-07 for higher counts).
    #[serde(default = "default_journal_mib")]
    pub default_journal_mib: u32,
    /// Blocker D: set when prior accounting was unavailable or a quarantined pool holds
    /// unaccounted live mappings. Blocks new parity capacity spending while Safe stays up.
    #[serde(default)]
    pub accounting_incomplete: bool,
    /// Set while folders that exist already are admitted.
    #[serde(skip)]
    pub(super) existing: bool,
}

/// Host-visible rescue ledger directory (shared across separate CLI rescue invocations, Blocker D).
const RESCUE_LEDGER_DIR: &str = "/run/enzimos-server";

fn rescue_ledger_paths(dir: &str) -> (String, String) {
    (
        format!("{dir}/rescue-ledger.lock"),
        format!("{dir}/rescue-ledger.json"),
    )
}

fn with_host_rescue_lock<T>(
    dir: &str,
    f: impl FnOnce(&mut BTreeMap<String, MappingEntry>) -> Result<(T, bool)>,
) -> Result<T> {
    std::fs::create_dir_all(dir).map_err(super::unavailable)?;
    let (lock_path, json_path) = rescue_ledger_paths(dir);
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(super::unavailable)?;
    lock_file.lock().map_err(super::unavailable)?;
    let mut map: BTreeMap<String, MappingEntry> = if std::path::Path::new(&json_path)
        .try_exists()
        .map_err(super::unavailable)?
    {
        let raw = std::fs::read_to_string(&json_path).map_err(super::unavailable)?;
        serde_json::from_str(&raw).map_err(super::invalid)?
    } else {
        BTreeMap::new()
    };
    let (out, dirty) = f(&mut map)?;
    if dirty {
        let tmp = format!("{json_path}.tmp.{}", std::process::id());
        let bytes = serde_json::to_vec(&map).map_err(super::invalid)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .map_err(super::unavailable)?;
        std::io::Write::write_all(&mut f, &bytes).map_err(super::unavailable)?;
        f.sync_all().map_err(super::unavailable)?;
        std::fs::rename(&tmp, &json_path).map_err(super::unavailable)?;
    }
    Ok(out)
}

/// Identify volatile rescue-session keys (`{pool}:{home_id}:rescue:{sess}`) that belong
/// EXCLUSIVELY in the live host store under `/run` and MUST NEVER persist across reboot (Blocker D).
pub(crate) fn is_rescue_session_key(key: &str) -> bool {
    let mut parts = key.split(':');
    matches!(
        (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next()
        ),
        (Some(_), Some(_), Some("rescue"), Some(_), None)
    )
}

/// Remove volatile rescue-session keys from a persistent `AdmissionLedger` while
/// preserving steady and unrelated non-session `TemporaryRecovery` obligations.
pub(crate) fn strip_rescue_sessions(ledger: &mut AdmissionLedger) {
    ledger.mappings.retain(|k, _| !is_rescue_session_key(k));
}

/// Check whether ANY live kernel dm-integrity or md device exists for a rescue session
/// whose ledger key is `{pool}:{home_id}:rescue:{sess}` (prefix `ezr-{p8}-{h8}-{sess}`).
fn rescue_session_has_live_resources(key: &str, dm_dir: &str, md_dir: &str) -> bool {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() != 4 || parts[2] != "rescue" {
        return true; // Fail closed on unrecognized key format.
    }
    let p8 = &parts[0][..parts[0].len().min(8)];
    let h8 = &parts[1][..parts[1].len().min(8)];
    let sess = parts[3];
    let prefix = format!("ezr-{p8}-{h8}-{sess}");
    if let Ok(entries) = std::fs::read_dir(dm_dir) {
        for e in entries.flatten() {
            if let Some(name) = e.file_name().to_str()
                && name.starts_with(&prefix)
            {
                return true;
            }
        }
    }
    if std::path::Path::new(&format!("{md_dir}/{prefix}"))
        .try_exists()
        .unwrap_or(true)
    {
        return true;
    }
    false
}

/// Check whether ANY live kernel parity, FastMirror, or cache dm-integrity/md device exists
/// for `pool` (`ezp-{p8}-`, `ezfm-{p8}-`, or `ezc-{p8}-` under `/dev/mapper` or `/dev/md`).
/// Fails closed (`true`) if `/dev/mapper` cannot be read (Blocker D / M-C1a Blocker #3).
pub(crate) fn pool_has_live_parity_mappings_in(pool: &str, dm_dir: &str, md_dir: &str) -> bool {
    let p8 = &pool[..pool.len().min(8)];
    let prefixes = [
        format!("ezp-{p8}-"),
        format!("ezfm-{p8}-"),
        format!("ezc-{p8}-"),
    ];
    let matches_any = |name: &str| prefixes.iter().any(|p| name.starts_with(p));
    let Ok(entries) = std::fs::read_dir(dm_dir) else {
        return true;
    };
    for e in entries.flatten() {
        if let Some(name) = e.file_name().to_str()
            && matches_any(name)
        {
            return true;
        }
    }
    if let Ok(entries) = std::fs::read_dir(md_dir) {
        for e in entries.flatten() {
            if let Some(name) = e.file_name().to_str()
                && matches_any(name)
            {
                return true;
            }
        }
    }
    false
}

/// Retain all prior parity, FastMirror, cache, and dedicated-home charges for a quarantined
/// `pool` whenever isolation failed OR any live `ezp-` / `ezfm-` / `ezc-` kernel mapping
/// survived. Marks `accounting_incomplete = true` if live mappings exist without prior charges.
pub(crate) fn retain_live_pool_charges_in(
    pool: &str,
    iso_ok: bool,
    had_prior: bool,
    prev: &AdmissionLedger,
    dm_dir: &str,
    md_dir: &str,
    ledger: &mut AdmissionLedger,
) {
    let live = pool_has_live_parity_mappings_in(pool, dm_dir, md_dir);
    if !iso_ok || live {
        let mut copied = 0usize;
        for (k, v) in &prev.mappings {
            if v.pool == pool && !is_rescue_session_key(k) {
                ledger
                    .mappings
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
                copied += 1;
            }
        }
        for (fk, fv) in &prev.fast_mirrors {
            if fv.pool == pool {
                ledger
                    .fast_mirrors
                    .entry(fk.clone())
                    .or_insert_with(|| fv.clone());
                copied += 1;
            }
        }
        for (ck, cv) in &prev.cache_attachments {
            if cv.pool == pool {
                ledger
                    .cache_attachments
                    .entry(ck.clone())
                    .or_insert_with(|| cv.clone());
                copied += 1;
            }
        }
        for (hk, hv) in &prev.dedicated_homes {
            if hv.pool == pool {
                ledger
                    .dedicated_homes
                    .entry(hk.clone())
                    .or_insert_with(|| hv.clone());
            }
        }
        if !had_prior || (live && copied == 0) {
            ledger.accounting_incomplete = true;
        }
    }
}

pub(crate) fn pool_has_live_parity_mappings(pool: &str) -> bool {
    pool_has_live_parity_mappings_in(pool, "/dev/mapper", "/dev/md")
}

/// Reconcile abandoned rescue sessions in the host-visible rescue ledger against live
/// dm/md resources: prunes sessions with NO live kernel devices and retains sessions
/// whose kernel mappings survived an abrupt CLI kill (Blocker D).
pub(super) fn reconcile_host_rescue_ledger() -> Result<BTreeMap<String, MappingEntry>> {
    reconcile_host_rescue_ledger_in(RESCUE_LEDGER_DIR, "/dev/mapper", "/dev/md")
}

pub(crate) fn reconcile_host_rescue_ledger_in(
    dir: &str,
    dm_dir: &str,
    md_dir: &str,
) -> Result<BTreeMap<String, MappingEntry>> {
    with_host_rescue_lock(dir, |active| {
        let before = active.len();
        active.retain(|k, _| rescue_session_has_live_resources(k, dm_dir, md_dir));
        let dirty = active.len() != before;
        Ok((active.clone(), dirty))
    })
}

/// Atomically reconcile abandoned sessions and RESERVE a rescue session under the host
/// lock BEFORE the first allocation (Blocker D).
pub(super) fn reserve_shared_rescue_slices(
    base_ledger: &AdmissionLedger,
    key: String,
    entry: MappingEntry,
) -> Result<()> {
    reserve_shared_rescue_slices_in(
        RESCUE_LEDGER_DIR,
        "/dev/mapper",
        "/dev/md",
        base_ledger,
        key,
        entry,
    )
}

pub(crate) fn reserve_shared_rescue_slices_in(
    dir: &str,
    dm_dir: &str,
    md_dir: &str,
    base_ledger: &AdmissionLedger,
    key: String,
    entry: MappingEntry,
) -> Result<()> {
    with_host_rescue_lock(dir, |active| {
        active.retain(|k, _| rescue_session_has_live_resources(k, dm_dir, md_dir));
        let mut combined = base_ledger.clone();
        // Blocker D: reconcile the base too — never carry stale rescue-session keys from persistent state!
        strip_rescue_sessions(&mut combined);
        for (k, v) in active.iter() {
            combined
                .mappings
                .entry(k.clone())
                .or_insert_with(|| v.clone());
        }
        combined.admit_slices(key.clone(), entry.clone())?;
        active.insert(key, entry);
        Ok(((), true))
    })
}

/// Release a host-visible rescue reservation ONLY after cleanup is verified complete (Blocker D).
pub(super) fn release_shared_rescue_slices(key: &str) -> Result<()> {
    release_shared_rescue_slices_in(RESCUE_LEDGER_DIR, key)
}

pub(crate) fn release_shared_rescue_slices_in(dir: &str, key: &str) -> Result<()> {
    with_host_rescue_lock(dir, |active| {
        let changed = active.remove(key).is_some();
        Ok(((), changed))
    })
}

/// Result of per-pool boot admission reconstruction (Blocker D).
#[derive(Clone, Debug)]
pub struct LedgerReconstruction {
    pub ledger: AdmissionLedger,
    pub quarantined_pools: BTreeMap<String, String>,
    pub parity_quarantined_pools: BTreeMap<String, String>,
}

fn default_journal_mib() -> u32 {
    8
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostBudget {
    pub default_journal_mib: u32,
    pub max_total_slices: usize,
    pub reserved_for_recovery: usize,
    pub sellable_slices: usize,
    pub slices_in_use: usize,
    pub slices_preparing: usize,
    pub slices_available: usize,
    pub dedicated_homes_used: usize,
    pub dedicated_homes_max: usize,
    pub estimated_ram_mib: u64,
    pub ram_budget_mib: u64,
    #[serde(default)]
    pub active_caches_used: usize,
    #[serde(default = "default_active_caches_max")]
    pub active_caches_max: usize,
}

impl HostBudget {
    /// How many disk places protected storage has, and how many it uses.
    pub(super) fn places(&self) -> (usize, usize) {
        let used = self.slices_in_use + self.slices_preparing;
        (self.sellable_slices.max(used), used)
    }

    pub(super) fn require_room(&self, count: usize, what: &str) -> Result<()> {
        if count > self.slices_available {
            return Err(no_place(what, count, self));
        }
        Ok(())
    }
}

fn default_active_caches_max() -> usize {
    super::policy::MAX_ACTIVE_CACHES_PER_HOST
}

/// The limits for something new, and for what already exists: a quarter of the
/// memory, so that disks moved to a smaller server still open.
fn ram_limits(mem_mib: u64) -> (u64, u64) {
    let new = (mem_mib / 8).clamp(HOST_RAM_BUDGET_MIB, MAX_HOST_RAM_BUDGET_MIB);
    (new, new.max(mem_mib / 4))
}

#[cfg(test)]
thread_local!(static TEST_MEMORY_MIB: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });

#[cfg(test)]
pub(super) fn host_memory_mib() -> u64 {
    TEST_MEMORY_MIB.get()
}

#[cfg(not(test))]
pub(super) fn host_memory_mib() -> u64 {
    let field = |line: &str| {
        let kib = line.strip_prefix("MemTotal:")?.split_whitespace().next()?;
        kib.parse::<u64>().ok()
    };
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| s.lines().find_map(field))
        .unwrap_or(0)
        / 1024
}

/// Memory that each member of a parity array may use for parts of rows, so that
/// saves on slow disks wait less for the old contents.
pub(super) fn stripe_cache_mib() -> u64 {
    // Servers report a little less memory than they are sold with.
    if host_memory_mib() < 7 * 1024 { 4 } else { 16 }
}

pub(super) const FULL: &str = "smart-parity-full";

pub(super) const NO_PARITY: &str = "This server can't set up Parity on these disks.";

/// `what` says what this server can't do, and `more` how many places it needs.
pub(super) fn no_place(what: &str, more: usize, host: &HostBudget) -> crate::operation::Refusal {
    let (max, used) = host.places();
    crate::operation::Refusal(
        FULL,
        format!(
            "{what} Parity folders, Fast mirrors and SSD caches can use {max} disk places together. {used} are in use, and this needs {more} more. A disk can take more than one place."
        ),
    )
}

pub(super) fn too_little_memory(needed: u64, limit: u64) -> String {
    format!(
        "This server has too little memory for this. Its storage would need {needed} MiB, and at most {limit} MiB can be used for it."
    )
}

fn too_little_to_open(needed: u64, limit: u64) -> String {
    // Servers report a little less memory than they are sold with.
    let gib = (needed * 9).div_ceil(2 * 1024);
    format!(
        "This server has too little memory to open these folders. Its storage would need {needed} MiB, and at most {limit} MiB can be used for it. Your files are fine, and the folders need a server with at least {gib} GB of memory."
    )
}

impl AdmissionLedger {
    fn ram_limit(&self) -> u64 {
        let (new, existing) = ram_limits(host_memory_mib());
        if self.existing { existing } else { new }
    }

    fn require_ram(&self, needed: u64) -> Result<()> {
        let limit = self.ram_limit();
        let text = if self.existing {
            too_little_to_open
        } else {
            too_little_memory
        };
        require(needed <= limit, &text(needed, limit))
    }

    pub fn max_total_mappings(&self) -> usize {
        if self.default_journal_mib <= 4 {
            MAX_INTEGRITY_MAPPINGS_4M
        } else {
            MAX_INTEGRITY_MAPPINGS_8M
        }
    }

    pub fn steady_mappings(&self) -> usize {
        let base: usize = self
            .mappings
            .values()
            .filter(|m| m.role != MappingRole::TemporaryRecovery)
            .map(|m| m.count)
            .sum();
        let cache: usize = self
            .cache_attachments
            .values()
            .map(|c| c.integrity_mappings)
            .sum();
        let fm: usize = self
            .fast_mirrors
            .values()
            .map(|f| f.integrity_mappings)
            .sum();
        base + cache + fm
    }

    /// Dynamic worst-case recovery reserve (Revision 3 §5):
    /// max(4, worst_case_single_home_stack_mappings), accounting for multi-tier spanned parity homes
    /// as well as parity + mirrored cache stacks.
    pub fn effective_recovery_reserve(&self) -> usize {
        let mut worst = RECOVERY_MAPPING_RESERVE;
        let mut by_home: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for m in self.mappings.values() {
            if m.role != MappingRole::TemporaryRecovery {
                *by_home.entry((&m.pool, &m.home_id)).or_insert(0) += m.count;
            }
        }
        for total in by_home.values() {
            worst = worst.max(*total);
        }
        for c in self.cache_attachments.values() {
            worst = worst.max(c.origin_integrity_mappings.min(6) + c.integrity_mappings);
        }
        worst.min(self.max_total_mappings())
    }

    pub fn preparing_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| {
                matches!(
                    m.role,
                    MappingRole::Promised | MappingRole::Initialising | MappingRole::Replacement
                )
            })
            .map(|m| m.count)
            .sum()
    }

    pub fn open_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| m.role == MappingRole::Open)
            .map(|m| m.count)
            .sum()
    }

    pub fn temporary_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| m.role == MappingRole::TemporaryRecovery)
            .map(|m| m.count)
            .sum()
    }

    /// Projected peak RAM in MiB including worst-case recovery overlap and 15% safety margin.
    pub fn projected_ram_mib(
        &self,
        extra_slices: usize,
        extra_journal_mib: u32,
        extra_homes: usize,
    ) -> u64 {
        let mut base: u64 = 0;
        // The figures below cover the small stripe cache of small servers.
        let large_cache = stripe_cache_mib() - 4;
        for m in self.mappings.values() {
            let per = if m.journal_mib <= 4 {
                RAM_PER_4M_MAPPING_MIB
            } else {
                RAM_PER_8M_MAPPING_MIB
            };
            let per = per + large_cache;
            base = base.saturating_add(per * m.count as u64);
        }
        let extra_per = if extra_journal_mib <= 4 {
            RAM_PER_4M_MAPPING_MIB
        } else {
            RAM_PER_8M_MAPPING_MIB
        };
        let extra_per = extra_per + large_cache;
        base = base.saturating_add(extra_per * extra_slices as u64);
        // Always include the dynamic reserved recovery overlay slots if not already active.
        let active_recovery = self.temporary_mappings();
        let unallocated_recovery = self
            .effective_recovery_reserve()
            .saturating_sub(active_recovery);
        let rec_per = if self.default_journal_mib <= 4 {
            RAM_PER_4M_MAPPING_MIB
        } else {
            RAM_PER_8M_MAPPING_MIB
        };
        base = base.saturating_add(rec_per * unallocated_recovery as u64);
        // M-C: charge width-derived cache integrity mappings, RAID1 overhead, SMQ policy RAM,
        // and empirical transient migration peak (120 MiB per active cache).
        for c in self.cache_attachments.values() {
            let per = if c.journal_mib <= 4 {
                RAM_PER_4M_MAPPING_MIB
            } else {
                RAM_PER_8M_MAPPING_MIB
            };
            base = base.saturating_add(per * c.integrity_mappings as u64);
            if c.width >= 2 {
                base = base.saturating_add(RAM_PER_RAID1_OVERHEAD_MIB);
            }
            base = base.saturating_add(super::policy::CachePolicy::smq_ram_mib(c.cache_blocks));
            base = base.saturating_add(RAM_PER_ACTIVE_CACHE_PEAK_MIB);
        }
        for f in self.fast_mirrors.values() {
            let per = if f.journal_mib <= 4 {
                RAM_PER_4M_MAPPING_MIB
            } else {
                RAM_PER_8M_MAPPING_MIB
            };
            base = base.saturating_add(per * f.integrity_mappings as u64);
            base = base.saturating_add(RAM_PER_RAID1_OVERHEAD_MIB);
        }
        let homes = self.dedicated_homes.len() + extra_homes;
        base = base.saturating_add(RAM_PER_DEDICATED_HOME_MIB * homes as u64);
        // Apply 15% variance margin (plan §19.3): ceil(base * 115 / 100).
        base.saturating_mul(115).div_ceil(100)
    }

    pub fn budget(&self) -> HostBudget {
        let max_total = self.max_total_mappings();
        let reserve = self.effective_recovery_reserve();
        let sellable = max_total.saturating_sub(reserve);
        let steady = self.steady_mappings();
        HostBudget {
            default_journal_mib: self.default_journal_mib,
            max_total_slices: max_total,
            reserved_for_recovery: reserve,
            sellable_slices: sellable,
            slices_in_use: self.open_mappings()
                + self
                    .cache_attachments
                    .values()
                    .map(|c| c.integrity_mappings)
                    .sum::<usize>()
                + self
                    .fast_mirrors
                    .values()
                    .map(|f| f.integrity_mappings)
                    .sum::<usize>(),
            slices_preparing: self.preparing_mappings(),
            slices_available: sellable.saturating_sub(steady),
            dedicated_homes_used: self.dedicated_homes.len(),
            dedicated_homes_max: MAX_DEDICATED_HOMES,
            estimated_ram_mib: self.projected_ram_mib(0, self.default_journal_mib, 0),
            ram_budget_mib: self.ram_limit(),
            active_caches_used: self.cache_attachments.len(),
            active_caches_max: super::policy::MAX_ACTIVE_CACHES_PER_HOST,
        }
    }

    /// Admit a Stage D dm-cache attachment under width-derived integrity mapping,
    /// active-cache concurrency, block-count, dynamic recovery reserve, and host RAM caps.
    pub fn admit_cache(&mut self, key: String, charge: CacheAttachmentCharge) -> Result<()> {
        require(
            self.existing || !self.accounting_incomplete,
            "host storage accounting incomplete; refusing new SSD cache admission",
        )?;
        require(
            charge.pool.is_ascii()
                && charge.home_id.is_ascii()
                && key == format!("{}:{}:cache", charge.pool, charge.home_id)
                && !self.cache_attachments.contains_key(&key)
                && self.cache_attachments.values().all(|other| {
                    other.pool.is_ascii()
                        && other.home_id.is_ascii()
                        && super::ssd_tier::cache_dm_name(&other.pool, &other.home_id)
                            != super::ssd_tier::cache_dm_name(&charge.pool, &charge.home_id)
                }),
            "duplicate SSD cache owner or kernel name",
        )?;
        require(
            self.existing
                || self.cache_attachments.len() < super::policy::MAX_ACTIVE_CACHES_PER_HOST,
            "host active SSD cache limit reached",
        )?;
        require(
            charge.cache_blocks > 0
                && charge.cache_blocks <= super::policy::MAX_CACHE_BLOCKS_PER_ATTACHMENT,
            "SSD cache block count exceeds host ceiling",
        )?;
        require(
            (1..=2).contains(&charge.width) && (!charge.writeback || charge.width == 2),
            "SSD cache requires one or two disks and WriteBack requires two",
        )?;
        require(
            charge.journal_mib == 4 || charge.journal_mib == 8,
            "unsupported integrity journal size for SSD cache (only 4 MiB and 8 MiB are qualified)",
        )?;
        let expected_int = if charge.width >= 2 { 2 } else { 0 };
        require(
            charge.integrity_mappings == expected_int,
            "cache integrity mapping charge does not match physical SSD width",
        )?;
        let mut trial = self.clone();
        trial.cache_attachments.insert(key.clone(), charge.clone());
        require(
            trial.has_room(),
            "This server can't run another SSD cache next to its other caches, Fast mirrors and Parity folders. Remove one of them first.",
        )?;
        let ram = trial.projected_ram_mib(0, charge.journal_mib, 0);
        trial.require_ram(ram)?;
        self.cache_attachments.insert(key, charge);
        Ok(())
    }

    /// Admit a Stage C FastMirror set (2 integrity mappings + 4 MiB RAID1 + 1 dedicated home).
    pub fn admit_fast_mirror(&mut self, key: String, charge: FastMirrorCharge) -> Result<()> {
        require(
            self.existing || !self.accounting_incomplete,
            "host storage accounting incomplete; refusing new Fast mirror admission",
        )?;
        require(
            !self.fast_mirrors.contains_key(&key),
            "duplicate Fast mirror admission",
        )?;
        require(
            charge.journal_mib == 4 || charge.journal_mib == 8,
            "unsupported integrity journal size for Fast mirror (only 4 MiB and 8 MiB are qualified)",
        )?;
        require(
            charge.integrity_mappings == 2,
            "Fast mirror must charge exactly 2 integrity mappings (1 per side)",
        )?;
        let mut trial = self.clone();
        trial.admit_dedicated_home(DedicatedHomeEntry {
            pool: charge.pool.clone(),
            home_id: charge.home_id.clone(),
            folder_id: charge.home_id.clone(),
        })?;
        trial.fast_mirrors.insert(key.clone(), charge.clone());
        require(
            trial.has_room(),
            "This server can't run another Fast mirror next to its other Fast mirrors, SSD caches and Parity folders. Remove one of them first.",
        )?;
        let ram = trial.projected_ram_mib(0, charge.journal_mib, 0);
        trial.require_ram(ram)?;
        *self = trial;
        Ok(())
    }

    /// What exists already is only limited by the memory that it needs.
    fn has_room(&self) -> bool {
        let steady = self.steady_mappings();
        self.existing
            || steady + self.effective_recovery_reserve() <= self.max_total_mappings()
                && steady + self.temporary_mappings() <= self.max_total_mappings()
    }

    /// Checks that `count` more disks fit into new or larger parity storage.
    /// `what` says what this server can't do otherwise.
    pub(super) fn require_room(&self, count: usize, what: &str) -> Result<()> {
        require(
            !self.accounting_incomplete,
            "host storage accounting incomplete; refusing new parity allocation until surviving mappings are reconciled",
        )?;
        self.budget().require_room(count, what)?;
        require(
            self.steady_mappings() + count + self.temporary_mappings() <= self.max_total_mappings(),
            "host mapping ceiling reached with active rescue sessions",
        )
    }

    /// Checks that parity storage can have `count` places instead of the ones it
    /// has. Its own places don't count against it.
    pub(super) fn require_room_to_change(&self, key: &str, count: usize, what: &str) -> Result<()> {
        let mut others = self.clone();
        let held = others.mappings.remove(key).map_or(0, |e| e.count);
        others.require_room(count, what).map_err(|e| {
            if e.0 != FULL {
                return e;
            }
            no_place(what, count.saturating_sub(held), &self.budget())
        })
    }

    /// Admit steady-state or recovery parity slices (always preserving RECOVERY_MAPPING_RESERVE
    /// for new storage and enforcing the host RAM budget on every role).
    pub fn admit_slices(&mut self, key: String, entry: MappingEntry) -> Result<()> {
        require(entry.count > 0, "empty slice reservation")?;
        require(
            entry.journal_mib == 4 || entry.journal_mib == 8,
            "unsupported integrity journal size (only 4 MiB and 8 MiB are qualified)",
        )?;
        require(
            !self.mappings.contains_key(&key),
            "duplicate slice reservation",
        )?;
        if entry.role != MappingRole::TemporaryRecovery && !self.existing {
            self.require_room(entry.count, "This server can't set up more Parity storage.")?;
        }
        let mut trial = self.clone();
        trial.mappings.insert(key.clone(), entry.clone());
        let ram = trial.projected_ram_mib(0, trial.default_journal_mib, 0);
        // Files are rescued on a server at its limit, too.
        if entry.role == MappingRole::TemporaryRecovery {
            let (_, limit) = ram_limits(host_memory_mib());
            require(ram <= limit, &too_little_memory(ram, limit))?;
        } else {
            trial.require_ram(ram)?;
        }
        self.mappings.insert(key, entry);
        Ok(())
    }

    pub fn release_slices(&mut self, key: &str) -> bool {
        self.mappings.remove(key).is_some()
    }

    /// Admit a dedicated per-folder btrfs home against both the count cap and RAM envelope.
    pub fn admit_dedicated_home(&mut self, entry: DedicatedHomeEntry) -> Result<()> {
        if self.dedicated_homes.contains_key(&entry.home_id) {
            return Ok(());
        }
        require(
            self.existing || self.dedicated_homes.len() < MAX_DEDICATED_HOMES,
            &format!(
                "this server supports up to {MAX_DEDICATED_HOMES} dedicated folder layouts ({MAX_DEDICATED_HOMES} in use)"
            ),
        )?;
        let ram = self.projected_ram_mib(0, self.default_journal_mib, 1);
        self.require_ram(ram)?;
        self.dedicated_homes.insert(entry.home_id.clone(), entry);
        Ok(())
    }

    pub fn admit_dedicated_home_with_live_rescue(
        &mut self,
        entry: DedicatedHomeEntry,
    ) -> Result<()> {
        let live_rescue = reconcile_host_rescue_ledger()?;
        let mut combined = self.clone();
        strip_rescue_sessions(&mut combined);
        for (k, v) in live_rescue {
            combined.mappings.entry(k).or_insert(v);
        }
        combined.admit_dedicated_home(entry.clone())?;
        self.admit_dedicated_home(entry)
    }

    pub fn release_dedicated_home(&mut self, home_id: &str) -> bool {
        self.dedicated_homes.remove(home_id).is_some()
    }

    /// Admit all parity sets and dedicated homes of a pool layout (e.g. on import, Blocker D).
    pub fn admit_pool_layout(
        &mut self,
        pool: &str,
        decision_txid: &str,
        generation: u64,
        layout: &super::Layout,
    ) -> Result<()> {
        let mut trial = self.clone();
        let mut parity_obs = Vec::new();
        let mut home_obs = Vec::new();
        for set in &layout.parity_sets {
            let role = match set.state {
                super::records::ParitySetState::Initialising => MappingRole::Initialising,
                _ => MappingRole::Open,
            };
            let j_mib = set
                .members
                .first()
                .map(|m| (m.journal_size >> 20) as u32)
                .unwrap_or(trial.default_journal_mib);
            let key = format!("{pool}:{}:steady", set.home_id);
            trial.admit_slices(
                key,
                MappingEntry {
                    pool: pool.to_owned(),
                    home_id: set.home_id.clone(),
                    role,
                    journal_mib: j_mib,
                    count: set.total_slice_count(),
                },
            )?;
            let mut members: Vec<String> =
                set.members.iter().map(|m| m.member_guid.clone()).collect();
            members.sort();
            parity_obs.push(ParityObligation {
                home_id: set.home_id.clone(),
                journal_mib: j_mib,
                members,
            });
        }
        for area in &layout.areas {
            if let Some(fid) = &area.exclusive_folder {
                trial.admit_dedicated_home(DedicatedHomeEntry {
                    pool: pool.to_owned(),
                    home_id: area.fs_uuid.clone(),
                    folder_id: fid.clone(),
                })?;
                home_obs.push(area.fs_uuid.clone());
            }
        }
        for fm in &layout.fast_mirrors {
            let key = format!("{pool}:{}:fast-mirror", fm.home_id);
            trial.admit_fast_mirror(
                key,
                FastMirrorCharge {
                    pool: pool.to_owned(),
                    home_id: fm.home_id.clone(),
                    integrity_mappings: 2,
                    journal_mib: trial.default_journal_mib,
                },
            )?;
            home_obs.push(fm.home_id.clone());
        }
        for ca in &layout.cache_attachments {
            let key = format!("{pool}:{}:cache", ca.home_id);
            let width = ca.cache_members.len();
            let blocks = ca
                .data_sectors
                .checked_div(u64::from(ca.block_size_sectors.max(1)))
                .unwrap_or(1)
                .max(1);
            let origin_int = layout
                .parity_sets
                .iter()
                .find(|ps| ps.home_id == ca.home_id)
                .map(|ps| ps.members.len())
                .unwrap_or(0);
            trial.admit_cache(
                key,
                CacheAttachmentCharge {
                    pool: pool.to_owned(),
                    home_id: ca.home_id.clone(),
                    width,
                    integrity_mappings: if width >= 2 { 2 } else { 0 },
                    cache_blocks: blocks,
                    journal_mib: trial.default_journal_mib,
                    origin_integrity_mappings: origin_int,
                    writeback: ca.mode == super::policy::CacheMode::WriteBack,
                },
            )?;
        }
        let fm_obs: Vec<String> = layout
            .fast_mirrors
            .iter()
            .map(|fm| fm.home_id.clone())
            .collect();
        let cache_obs: Vec<String> = layout
            .cache_attachments
            .iter()
            .map(|ca| ca.home_id.clone())
            .collect();
        trial.pool_coverage.insert(
            pool.to_owned(),
            PoolCoverage {
                decision_txid: decision_txid.to_owned(),
                generation,
                parity: parity_obs,
                dedicated_homes: home_obs,
                fast_mirrors: fm_obs,
                cache_attachments: cache_obs,
            },
        );
        trial.quarantined_pools.remove(pool);
        trial.parity_quarantined_pools.remove(pool);
        *self = trial;
        Ok(())
    }

    /// Blocker 4 (M-C1a): restore all admitted charges for an offline/degraded pool from the
    /// prior ledger and verify every home listed in `cov` is accounted for.
    pub(crate) fn restore_covered_pool_charges(
        &mut self,
        pool: &str,
        prev: &AdmissionLedger,
        cov: &PoolCoverage,
    ) -> Result<()> {
        let mut trial = self.clone();
        for (k, v) in &prev.mappings {
            if v.pool == pool && !is_rescue_session_key(k) && !trial.mappings.contains_key(k) {
                trial.admit_slices(k.clone(), v.clone())?;
            }
        }
        for (fk, fv) in &prev.fast_mirrors {
            if fv.pool == pool && !trial.fast_mirrors.contains_key(fk) {
                trial.admit_fast_mirror(fk.clone(), fv.clone())?;
            }
        }
        for (ck, cv) in &prev.cache_attachments {
            if cv.pool == pool && !trial.cache_attachments.contains_key(ck) {
                trial.admit_cache(ck.clone(), cv.clone())?;
            }
        }
        for v in prev.dedicated_homes.values() {
            if v.pool == pool && !trial.dedicated_homes.contains_key(&v.home_id) {
                trial.admit_dedicated_home(v.clone())?;
            }
        }
        for fm_home in &cov.fast_mirrors {
            let fm_key = format!("{pool}:{fm_home}:fast-mirror");
            require(
                trial.fast_mirrors.contains_key(&fm_key)
                    && trial.dedicated_homes.contains_key(fm_home),
                &format!(
                    "inconsistent pool coverage: FastMirror {fm_home} missing admission charge"
                ),
            )?;
        }
        for dh in &cov.dedicated_homes {
            require(
                trial.dedicated_homes.contains_key(dh),
                &format!(
                    "inconsistent pool coverage: dedicated home {dh} missing admission charge"
                ),
            )?;
        }
        trial.pool_coverage.insert(pool.to_owned(), cov.clone());
        *self = trial;
        Ok(())
    }

    /// Record decision-bound `pool_coverage` for a pool whose layout has already been
    /// admitted and just committed a new `txid`/`generation` (e.g. snapshot/delete/restore/
    /// FastMirror create or replace), so a subsequent degraded boot recognizes the tip.
    pub fn record_pool_coverage(
        &mut self,
        pool: &str,
        decision_txid: &str,
        generation: u64,
        layout: &super::Layout,
    ) {
        let mut parity_obs = Vec::new();
        let mut home_obs = Vec::new();
        for set in &layout.parity_sets {
            let j_mib = set
                .members
                .first()
                .map(|m| (m.journal_size >> 20) as u32)
                .unwrap_or(self.default_journal_mib);
            let mut members: Vec<String> =
                set.members.iter().map(|m| m.member_guid.clone()).collect();
            members.sort();
            parity_obs.push(ParityObligation {
                home_id: set.home_id.clone(),
                journal_mib: j_mib,
                members,
            });
        }
        for area in &layout.areas {
            if area.exclusive_folder.is_some() {
                home_obs.push(area.fs_uuid.clone());
            }
        }
        let mut fm_obs = Vec::new();
        for fm in &layout.fast_mirrors {
            home_obs.push(fm.home_id.clone());
            fm_obs.push(fm.home_id.clone());
        }
        let cache_obs: Vec<String> = layout
            .cache_attachments
            .iter()
            .map(|ca| ca.home_id.clone())
            .collect();
        self.pool_coverage.insert(
            pool.to_owned(),
            PoolCoverage {
                decision_txid: decision_txid.to_owned(),
                generation,
                parity: parity_obs,
                dedicated_homes: home_obs,
                fast_mirrors: fm_obs,
                cache_attachments: cache_obs,
            },
        );
    }

    /// Blocker D: check import admission against a transient combined ledger
    /// (persistent ledger + reconciled live `/run` rescue entries), propagating
    /// reconciliation errors, and mutate `self` with ONLY the durable entries.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit_pool_layout_with_live_rescue_in(
        &mut self,
        dir: &str,
        dm_dir: &str,
        md_dir: &str,
        pool: &str,
        decision_txid: &str,
        generation: u64,
        layout: &super::Layout,
    ) -> Result<()> {
        let live_rescue = reconcile_host_rescue_ledger_in(dir, dm_dir, md_dir)?;
        let mut combined = self.clone();
        strip_rescue_sessions(&mut combined);
        for (k, v) in live_rescue {
            combined.mappings.entry(k).or_insert(v);
        }
        combined.existing = true;
        combined.admit_pool_layout(pool, decision_txid, generation, layout)?;
        self.existing = true;
        let admitted = self.admit_pool_layout(pool, decision_txid, generation, layout);
        self.existing = false;
        admitted
    }

    pub fn admit_pool_layout_with_live_rescue(
        &mut self,
        pool: &str,
        decision_txid: &str,
        generation: u64,
        layout: &super::Layout,
    ) -> Result<()> {
        self.admit_pool_layout_with_live_rescue_in(
            RESCUE_LEDGER_DIR,
            "/dev/mapper",
            "/dev/md",
            pool,
            decision_txid,
            generation,
            layout,
        )
    }
}

impl AdmissionLedger {
    /// Drops everything a destroyed pool was charged for.
    pub(super) fn release_pool(&mut self, pool: &str) {
        self.mappings.retain(|_, v| v.pool != pool);
        self.dedicated_homes.retain(|_, v| v.pool != pool);
        self.cache_attachments.retain(|_, v| v.pool != pool);
        self.fast_mirrors.retain(|_, v| v.pool != pool);
        self.pool_coverage.remove(pool);
        self.quarantined_pools.remove(pool);
        self.parity_quarantined_pools.remove(pool);
    }
}

impl Store {
    pub fn admission_ledger(&self) -> Result<AdmissionLedger> {
        if !self.journal.exists(LEDGER_PATH)? {
            return Ok(AdmissionLedger {
                default_journal_mib: default_journal_mib(),
                ..Default::default()
            });
        }
        let mut ledger: AdmissionLedger = self.journal.single(LEDGER_PATH)?;
        // Blocker D: volatile rescue-session keys live exclusively in `/run`.
        strip_rescue_sessions(&mut ledger);
        Ok(ledger)
    }

    pub fn save_admission_ledger(&mut self, ledger: &AdmissionLedger) -> Result<()> {
        require(
            ledger.default_journal_mib == 4 || ledger.default_journal_mib == 8,
            "unsupported journal size",
        )?;
        let mut clean = ledger.clone();
        strip_rescue_sessions(&mut clean);
        self.journal.replace(LEDGER_PATH, &clean)?;
        super::store::cache_ledger(&clean);
        Ok(())
    }

    pub fn host_budget(&self) -> Result<HostBudget> {
        Ok(self.admission_ledger()?.budget())
    }

    /// Continuing per-pool admission fence consulted at EVERY open, activation,
    /// writer admission, and rescue (Blocker D).
    pub fn check_pool_admitted(&self, pool: &str) -> Result<()> {
        let ledger = self.admission_ledger()?;
        if let Some(reason) = ledger.quarantined_pools.get(pool) {
            return Err(super::invalid(format!(
                "pool {pool} is quarantined by admission fence: {reason}"
            )));
        }
        Ok(())
    }

    /// Continuing parity-set admission fence consulted before assembling/opening
    /// ANY parity set (Blocker D).
    pub fn check_parity_admitted(&self, pool: &str, home_id: &str) -> Result<()> {
        self.check_pool_admitted(pool)?;
        let ledger = self.admission_ledger()?;
        if let Some(reason) = ledger.parity_quarantined_pools.get(pool) {
            return Err(super::invalid(format!(
                "parity sets on pool {pool} are quarantined by admission fence: {reason}"
            )));
        }
        let key = format!("{pool}:{home_id}:steady");
        require(
            ledger.mappings.contains_key(&key),
            &format!("parity set {home_id} on pool {pool} is not admitted in host ledger"),
        )?;
        Ok(())
    }

    /// Reconstruct the host-wide admission ledger PER POOL on boot/restart (Blocker D).
    /// - Healthy pools with verified layouts or decision-bound prior coverage are admitted.
    /// - Healthy pools with an ordinary Stage A pending job are NOT over-quarantined so
    ///   Stage A rollback/reconciliation can settle them.
    /// - Parity-only cap overflow quarantines ONLY parity sets for that pool, keeping
    ///   independent Stage A Safe homes available.
    /// - Quarantined pools immediately withdraw surviving mounts & workers; prior charges
    ///   are retained until withdrawal is verified!
    pub fn reconstruct_ledger(&mut self) -> Result<LedgerReconstruction> {
        let (had_prior, mut prev) = if self.journal.exists(LEDGER_PATH)? {
            match self.journal.single::<AdmissionLedger>(LEDGER_PATH) {
                Ok(l) => (true, l),
                Err(e) => {
                    tracing::warn!(%e, "prior admission ledger unreadable; rebuilding from verified pool records");
                    (
                        false,
                        AdmissionLedger {
                            default_journal_mib: default_journal_mib(),
                            ..Default::default()
                        },
                    )
                }
            }
        } else {
            (
                false,
                AdmissionLedger {
                    default_journal_mib: default_journal_mib(),
                    ..Default::default()
                },
            )
        };
        // Clean raw prior state of volatile rescue-session keys ONCE before any trial!
        strip_rescue_sessions(&mut prev);
        let prev_journal = prev.default_journal_mib;
        let mut ledger = AdmissionLedger {
            default_journal_mib: prev_journal,
            existing: true,
            ..Default::default()
        };
        let mut quarantined_pools = BTreeMap::new();
        let mut parity_quarantined_pools = BTreeMap::new();

        // Blocker D / M-C1a Blocker #3 helper: retain ALL prior parity, FastMirror, cache,
        // and dedicated-home charges for `pool` whenever isolation failed OR ANY live `ezp-`,
        // `ezfm-`, or `ezc-` dm-integrity/md mapping still exists for `pool`.
        let retain_charges_if_live = |pool: &str, iso_ok: bool, ledger: &mut AdmissionLedger| {
            retain_live_pool_charges_in(
                pool,
                iso_ok,
                had_prior,
                &prev,
                "/dev/mapper",
                "/dev/md",
                ledger,
            );
        };

        for pool in self.enrolled_pools()? {
            let h = match self.history(&pool) {
                Ok(h) => h,
                Err(e) => {
                    let reason = e.to_string();
                    tracing::error!(%pool, %reason, "quarantining pool with unreadable history");
                    let iso_ok = super::activation::isolate_pool(&pool).is_ok();
                    retain_charges_if_live(&pool, iso_ok, &mut ledger);
                    quarantined_pools.insert(pool, reason);
                    continue;
                }
            };
            if h.destroyed && self.pending_job(&pool)?.is_none() {
                continue;
            }
            // Check parity-create-job strictly FIRST (corrupt job quarantines this pool).
            let create_job_path = format!("pools/{pool}/parity-create-job");
            let active_pjob = if self.journal.exists(&create_job_path)? {
                match self
                    .journal
                    .single::<Option<super::parity::ParityCreateJob>>(&create_job_path)
                {
                    Ok(j) => j,
                    Err(e) => {
                        let reason = format!("corrupt parity-create-job: {e}");
                        tracing::error!(%pool, %reason, "quarantining pool");
                        let iso_ok = super::activation::isolate_pool(&pool).is_ok();
                        retain_charges_if_live(&pool, iso_ok, &mut ledger);
                        quarantined_pools.insert(pool, reason);
                        continue;
                    }
                }
            } else {
                None
            };

            match self.verified_layout(&pool) {
                Ok(layout) => {
                    let tip = h.tip().cloned().unwrap_or_else(|| super::Revision {
                        pool: pool.clone(),
                        installation: self.installation().to_owned(),
                        generation: 0,
                        writer_epoch: 0,
                        grant_epoch: 0,
                        txid: String::new(),
                        parent: None,
                        digest: String::new(),
                        min_reader: 4,
                        min_writer: 4,
                    });
                    // First admit Stage A dedicated homes independently.
                    let mut stage_a_trial = ledger.clone();
                    let mut home_obs = Vec::new();
                    let mut stage_a_ok = true;
                    for area in &layout.areas {
                        if let Some(fid) = &area.exclusive_folder {
                            if let Err(e) = stage_a_trial.admit_dedicated_home(DedicatedHomeEntry {
                                pool: pool.clone(),
                                home_id: area.fs_uuid.clone(),
                                folder_id: fid.clone(),
                            }) {
                                stage_a_ok = false;
                                let reason = e.to_string();
                                // Blocker D: never ignore isolation failure; retain charges unless verified closed!
                                let iso_ok = super::activation::isolate_pool(&pool).is_ok();
                                let parity_closed = layout.parity_sets.iter().all(|s| {
                                    super::parity::verify_parity_mappings_closed(&pool, s)
                                });
                                if !iso_ok || !parity_closed {
                                    for (k, v) in &prev.mappings {
                                        if v.pool == pool {
                                            ledger
                                                .mappings
                                                .entry(k.clone())
                                                .or_insert_with(|| v.clone());
                                        }
                                    }
                                }
                                quarantined_pools.insert(pool.clone(), reason);
                                break;
                            }
                            home_obs.push(area.fs_uuid.clone());
                        }
                    }
                    if !stage_a_ok {
                        continue;
                    }
                    // Now admit parity obligations (active parity-create-job + layout.parity_sets)
                    // on a trial clone; if parity alone exceeds cap, quarantine ONLY parity sets!
                    let mut parity_trial = stage_a_trial.clone();
                    let parity_res: Result<Vec<ParityObligation>> = (|| {
                        let mut charged_job: Option<ParityObligation> = None;
                        let mut obs = Vec::new();
                        if let Some(job) = &active_pjob {
                            require(
                                job.journal_mib == 4 || job.journal_mib == 8,
                                "corrupt parity-create-job journal size",
                            )?;
                            let mut members = job.members.clone();
                            members.sort();
                            let key = format!("{pool}:{}:steady", job.home_id);
                            parity_trial.admit_slices(
                                key,
                                MappingEntry {
                                    pool: pool.clone(),
                                    home_id: job.home_id.clone(),
                                    role: MappingRole::Initialising,
                                    journal_mib: job.journal_mib,
                                    count: members.len(),
                                },
                            )?;
                            let ob = ParityObligation {
                                home_id: job.home_id.clone(),
                                journal_mib: job.journal_mib,
                                members,
                            };
                            obs.push(ob.clone());
                            charged_job = Some(ob);
                        }
                        let change = super::parity::reshape::pending_job(&self.journal, &pool)?;
                        for set in &layout.parity_sets {
                            let j_mib = set
                                .members
                                .first()
                                .map(|m| (m.journal_size >> 20) as u32)
                                .unwrap_or(prev_journal);
                            let mut members: Vec<String> =
                                set.members.iter().map(|m| m.member_guid.clone()).collect();
                            members.sort();
                            let ob = ParityObligation {
                                home_id: set.home_id.clone(),
                                journal_mib: j_mib,
                                members,
                            };
                            // Deduplicate ONLY when home_id, journal_mib, AND member identities all match!
                            if charged_job.as_ref() == Some(&ob) {
                                continue;
                            }
                            let role = match set.state {
                                super::records::ParitySetState::Initialising => {
                                    MappingRole::Initialising
                                }
                                _ => MappingRole::Open,
                            };
                            let key = format!("{pool}:{}:steady", set.home_id);
                            parity_trial.admit_slices(
                                key,
                                MappingEntry {
                                    pool: pool.clone(),
                                    home_id: set.home_id.clone(),
                                    role,
                                    journal_mib: j_mib,
                                    count: change.as_ref().map_or_else(
                                        || set.total_slice_count(),
                                        |job| job.reservation(set),
                                    ),
                                },
                            )?;
                            obs.push(ob);
                        }
                        let ejob_path = format!("pools/{pool}/parity-expand-job");
                        if self.journal.exists(&ejob_path)?
                            && let Some(ejob) =
                                self.journal
                                    .single::<Option<super::parity::ParityExpandJob>>(&ejob_path)?
                        {
                            let already = layout.parity_sets.iter().any(|ps| {
                                ps.home_id == ejob.home_id
                                    && ps
                                        .extra_tiers
                                        .iter()
                                        .any(|t| t.tier_index == ejob.tier_index)
                            });
                            if !already {
                                let key =
                                    format!("{pool}:{}:expand-t{}", ejob.home_id, ejob.tier_index);
                                parity_trial.admit_slices(
                                    key,
                                    MappingEntry {
                                        pool: pool.clone(),
                                        home_id: ejob.home_id.clone(),
                                        role: MappingRole::Initialising,
                                        journal_mib: ejob.journal_mib,
                                        count: ejob.members.len(),
                                    },
                                )?;
                            }
                        }
                        for fm in &layout.fast_mirrors {
                            let key = format!("{pool}:{}:fast-mirror", fm.home_id);
                            parity_trial.admit_fast_mirror(
                                key,
                                FastMirrorCharge {
                                    pool: pool.clone(),
                                    home_id: fm.home_id.clone(),
                                    integrity_mappings: 2,
                                    journal_mib: prev_journal,
                                },
                            )?;
                        }
                        let fmjob_path = format!("pools/{pool}/fast-mirror-create-job");
                        if self.journal.exists(&fmjob_path)?
                            && let Some(fmjob) = self.journal.single::<Option<
                                super::ssd_tier::FastMirrorCreateJob,
                            >>(
                                &fmjob_path
                            )?
                            && !layout
                                .fast_mirrors
                                .iter()
                                .any(|f| f.home_id == fmjob.home_id)
                        {
                            let key = format!("{pool}:{}:fast-mirror", fmjob.home_id);
                            parity_trial.admit_fast_mirror(
                                key,
                                FastMirrorCharge {
                                    pool: pool.clone(),
                                    home_id: fmjob.home_id.clone(),
                                    integrity_mappings: 2,
                                    journal_mib: fmjob.journal_mib,
                                },
                            )?;
                        }
                        for ca in &layout.cache_attachments {
                            let key = format!("{pool}:{}:cache", ca.home_id);
                            let width = ca.cache_members.len();
                            let blocks = ca
                                .data_sectors
                                .checked_div(u64::from(ca.block_size_sectors.max(1)))
                                .unwrap_or(1)
                                .max(1);
                            let origin_int = layout
                                .parity_sets
                                .iter()
                                .find(|ps| ps.home_id == ca.home_id)
                                .map(|ps| ps.members.len())
                                .unwrap_or(0);
                            parity_trial.admit_cache(
                                key,
                                CacheAttachmentCharge {
                                    pool: pool.clone(),
                                    home_id: ca.home_id.clone(),
                                    width,
                                    integrity_mappings: if width >= 2 { 2 } else { 0 },
                                    cache_blocks: blocks,
                                    journal_mib: prev_journal,
                                    origin_integrity_mappings: origin_int,
                                    writeback: ca.mode == super::policy::CacheMode::WriteBack,
                                },
                            )?;
                        }
                        Ok(obs)
                    })();

                    match parity_res {
                        Ok(parity_obs) => {
                            let mut full_homes = home_obs.clone();
                            let mut fm_obs = Vec::new();
                            for fm in &layout.fast_mirrors {
                                full_homes.push(fm.home_id.clone());
                                fm_obs.push(fm.home_id.clone());
                            }
                            let cache_obs: Vec<String> = layout
                                .cache_attachments
                                .iter()
                                .map(|ca| ca.home_id.clone())
                                .collect();
                            parity_trial.pool_coverage.insert(
                                pool.clone(),
                                PoolCoverage {
                                    decision_txid: tip.txid,
                                    generation: tip.generation,
                                    parity: parity_obs,
                                    dedicated_homes: full_homes,
                                    fast_mirrors: fm_obs,
                                    cache_attachments: cache_obs,
                                },
                            );
                            ledger = parity_trial;
                        }
                        Err(e) => {
                            // Blocker D: parity-only cap overflow MUST withdraw mounts AND close md/dm mappings;
                            // retain mapping charges in ledger unless ALL parity mappings are verified closed!
                            let mut all_closed = true;
                            for set in &layout.parity_sets {
                                if super::parity::withdraw_and_close_parity_set(&pool, set).is_err()
                                    || !super::parity::verify_parity_mappings_closed(&pool, set)
                                {
                                    all_closed = false;
                                }
                            }
                            if !all_closed {
                                for (k, v) in &prev.mappings {
                                    if v.pool == pool {
                                        stage_a_trial
                                            .mappings
                                            .entry(k.clone())
                                            .or_insert_with(|| v.clone());
                                    }
                                }
                            }
                            stage_a_trial.pool_coverage.insert(
                                pool.clone(),
                                PoolCoverage {
                                    decision_txid: tip.txid,
                                    generation: tip.generation,
                                    parity: Vec::new(),
                                    dedicated_homes: home_obs,
                                    fast_mirrors: Vec::new(),
                                    cache_attachments: Vec::new(),
                                },
                            );
                            ledger = stage_a_trial;
                            parity_quarantined_pools.insert(pool, e.1);
                        }
                    }
                }
                Err(_) => {
                    if h.head.is_none() {
                        continue;
                    }
                    // Avoid over-quarantine: a pool with an active Stage A or M-B1/M-B3 durable intent job
                    // (including an unfinished Decide->Done commit) is allowed to reach activation record
                    // reconciliation and job roll-forward/rollback, BUT MUST retain its prior parity and
                    // dedicated-home charges while pending so new capacity cannot double-spend (Blocker D / M-B3 #1)!
                    if self.has_active_job(&pool)? {
                        let mut copied = 0usize;
                        for (k, v) in &prev.mappings {
                            if v.pool == pool && !is_rescue_session_key(k) {
                                ledger
                                    .mappings
                                    .entry(k.clone())
                                    .or_insert_with(|| v.clone());
                                copied += 1;
                            }
                        }
                        for (hk, hv) in &prev.dedicated_homes {
                            if hv.pool == pool {
                                ledger
                                    .dedicated_homes
                                    .entry(hk.clone())
                                    .or_insert_with(|| hv.clone());
                            }
                        }
                        for (fk, fv) in &prev.fast_mirrors {
                            if fv.pool == pool {
                                ledger
                                    .fast_mirrors
                                    .entry(fk.clone())
                                    .or_insert_with(|| fv.clone());
                            }
                        }
                        for (ck, cv) in &prev.cache_attachments {
                            if cv.pool == pool {
                                ledger
                                    .cache_attachments
                                    .entry(ck.clone())
                                    .or_insert_with(|| cv.clone());
                            }
                        }
                        if !had_prior && pool_has_live_parity_mappings(&pool) && copied == 0 {
                            ledger.accounting_incomplete = true;
                        }
                        continue;
                    }
                    // Offline/unsettled pool with committed head: require decision-bound prior coverage
                    // matching exact `head.revision.txid` and `generation`!
                    let head = h.head.as_ref().unwrap();
                    let cov = had_prior.then(|| prev.pool_coverage.get(&pool)).flatten();
                    let covered = cov.is_some_and(|c| {
                        c.decision_txid == head.revision.txid
                            && c.generation == head.revision.generation
                    });
                    if !covered {
                        let reason = format!(
                            "pool {pool} is offline/unsettled with no decision-bound prior coverage for txid {}",
                            head.revision.txid
                        );
                        tracing::error!(%pool, %reason, "quarantining uncovered offline pool");
                        let iso_ok = super::activation::isolate_pool(&pool).is_ok();
                        retain_charges_if_live(&pool, iso_ok, &mut ledger);
                        quarantined_pools.insert(pool, reason);
                        continue;
                    }
                    let Some(c) = cov else {
                        unreachable!("covered requires Some(cov)");
                    };
                    match ledger.restore_covered_pool_charges(&pool, &prev, c) {
                        Ok(()) => {}
                        Err(e) => {
                            let iso_ok = super::activation::isolate_pool(&pool).is_ok();
                            retain_charges_if_live(&pool, iso_ok, &mut ledger);
                            quarantined_pools.insert(pool, e.to_string());
                        }
                    }
                }
            }
        }
        // Blocker D: reconcile abandoned rescue sessions under `/run` at startup, keeping
        // rescue-session charges EXCLUSIVELY in the live host store (NEVER persisted into
        // `admission-ledger` where they would survive cleanup or reboot!).
        let _ = reconcile_host_rescue_ledger();
        // Propagate errors restoring unrelated (non-rescue-session) TemporaryRecovery obligations.
        restore_non_session_temporary_obligations(&prev, &quarantined_pools, &mut ledger)?;
        ledger.quarantined_pools = quarantined_pools.clone();
        ledger.parity_quarantined_pools = parity_quarantined_pools.clone();
        ledger.existing = false;
        self.save_admission_ledger(&ledger)?;
        Ok(LedgerReconstruction {
            ledger,
            quarantined_pools,
            parity_quarantined_pools,
        })
    }
}

/// Restore unrelated (non-rescue-session) `TemporaryRecovery` obligations from `prev` into
/// `ledger`, filtering out volatile rescue-session keys (`{pool}:{home}:rescue:{sess}`) so
/// dead rescue sessions NEVER survive cleanup or reboot (Blocker D).
pub(crate) fn restore_non_session_temporary_obligations(
    prev: &AdmissionLedger,
    quarantined_pools: &BTreeMap<String, String>,
    ledger: &mut AdmissionLedger,
) -> Result<()> {
    for (k, v) in &prev.mappings {
        if v.role == MappingRole::TemporaryRecovery
            && !is_rescue_session_key(k)
            && !quarantined_pools.contains_key(&v.pool)
            && !ledger.mappings.contains_key(k)
        {
            ledger.admit_slices(k.clone(), v.clone())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_keeps_live_rescue_charges_out_of_the_saved_ledger() {
        let base_dir = format!("/tmp/enz-import-rescue-test-{}", std::process::id());
        let dm_dir = format!("{base_dir}/mapper");
        let md_dir = format!("{base_dir}/md");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&dm_dir).unwrap();
        std::fs::create_dir_all(&md_dir).unwrap();

        // 12 steady 8 MiB slices across three 4-wide homes (explicitly set default_journal_mib = 8).
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        for h in ["h1", "h2", "h3"] {
            ledger
                .admit_slices(
                    format!("p1:{h}:steady"),
                    MappingEntry {
                        pool: "p1".into(),
                        home_id: h.into(),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: 4,
                    },
                )
                .unwrap();
        }

        // Two 3-wide live rescue sessions (6 live ezr mappings) under /run.
        let rk1 = "rescpool:reschm11:rescue:sessaaaa".to_owned();
        let rk2 = "rescpool:reschm22:rescue:sessbbbb".to_owned();
        for (rk, hm, sess) in [
            (&rk1, "reschm11", "sessaaaa"),
            (&rk2, "reschm22", "sessbbbb"),
        ] {
            reserve_shared_rescue_slices_in(
                &base_dir,
                &dm_dir,
                &md_dir,
                &ledger,
                rk.clone(),
                MappingEntry {
                    pool: "rescpool".into(),
                    home_id: hm.into(),
                    role: MappingRole::TemporaryRecovery,
                    journal_mib: 8,
                    count: 3,
                },
            )
            .unwrap();
            std::fs::write(format!("{dm_dir}/ezr-rescpool-{hm}-{sess}-ir-0"), b"").unwrap();
        }

        // Foreign pool layout with one 4-wide parity set.
        let mk_pm = |n: u8| super::super::records::ParityMember {
            absent: Default::default(),
            member_guid: format!("00000000-0000-0000-0000-00000000000{n}"),
            lv_uuid: format!("lv-{n}"),
            dm_uuid: format!("CRYPT-INTEGRITY-{n}"),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        };
        let foreign = super::super::Layout {
            local: Default::default(),
            name: "foreign".into(),
            members: vec![],
            retired: vec![],
            areas: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
            writers_active: None,
            active_writer_homes: Default::default(),
            parity_sets: vec![super::super::records::ParitySet {
                home_id: "f0000000000000000000000000000001".into(),
                md_uuid: "11111111:22222222:33333333:44444444".into(),
                fs_uuid: "00000000-0000-0000-0000-0000000000ff".into(),
                data_offset_sectors: 2048,
                chunk_bytes: 65536,
                member_bytes: 1 << 30,
                state: super::super::records::ParitySetState::Ready,
                policy: super::super::policy::LayoutPolicy {
                    recipe: super::super::policy::Recipe::Parity { p: 1 },
                    scope: super::super::policy::DiskScope::Auto,
                    media: super::super::policy::MediaFilter::Any,
                    cache: None,
                },
                members: vec![mk_pm(1), mk_pm(2), mk_pm(3), mk_pm(4)],
                extra_tiers: vec![],
                ready: None,
                marks: None,
            }],
        };

        // Fits alongside the live rescue charges without saving them.
        let mut small_foreign = foreign.clone();
        small_foreign.parity_sets[0].members.truncate(2);
        let mut small_ledger = ledger.clone();
        small_ledger
            .admit_pool_layout_with_live_rescue_in(
                &base_dir,
                &dm_dir,
                &md_dir,
                "foreign_small",
                "tx_s",
                1,
                &small_foreign,
            )
            .unwrap();
        assert!(
            !small_ledger
                .mappings
                .keys()
                .any(|k| is_rescue_session_key(k))
        );

        // Only durable entries are saved after the rescue has ended, too.
        std::fs::remove_file(format!("{dm_dir}/ezr-rescpool-reschm11-sessaaaa-ir-0")).unwrap();
        std::fs::remove_file(format!("{dm_dir}/ezr-rescpool-reschm22-sessbbbb-ir-0")).unwrap();
        ledger
            .admit_pool_layout_with_live_rescue_in(
                &base_dir, &dm_dir, &md_dir, "foreign1", "tx1", 1, &foreign,
            )
            .unwrap();
        assert!(
            ledger
                .mappings
                .contains_key("foreign1:f0000000000000000000000000000001:steady")
        );
        assert!(!ledger.mappings.keys().any(|k| is_rescue_session_key(k)));
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn rescue_session_charges_never_leak_into_persistent_ledger_across_reconstruct_and_reboot() {
        let base_dir = format!("/tmp/enz-rescue-reboot-test-{}", std::process::id());
        let dm_dir = format!("{base_dir}/mapper");
        let md_dir = format!("{base_dir}/md");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&dm_dir).unwrap();
        std::fs::create_dir_all(&md_dir).unwrap();

        // Start with 15 steady slices across four homes + 1 unrelated non-session TemporaryRecovery obligation.
        let mut persistent = AdmissionLedger::default();
        for (h, count) in [("h1", 4), ("h2", 4), ("h3", 4), ("h4", 3)] {
            persistent
                .admit_slices(
                    format!("p1:{h}:steady"),
                    MappingEntry {
                        pool: "p1".into(),
                        home_id: h.into(),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count,
                    },
                )
                .unwrap();
        }
        persistent
            .admit_slices(
                "p9:h9:rebuild-temp".into(),
                MappingEntry {
                    pool: "p9".into(),
                    home_id: "h9".into(),
                    role: MappingRole::TemporaryRecovery,
                    journal_mib: 8,
                    count: 1,
                },
            )
            .unwrap();

        // 1. Live rescue reserves 3 slices in /run and creates a live dm mapping.
        let dead_key = "poolaaaa:homebbbb:rescue:sess1111".to_owned();
        reserve_shared_rescue_slices_in(
            &base_dir,
            &dm_dir,
            &md_dir,
            &persistent,
            dead_key.clone(),
            MappingEntry {
                pool: "poolaaaa".into(),
                home_id: "homebbbb".into(),
                role: MappingRole::TemporaryRecovery,
                journal_mib: 8,
                count: 3,
            },
        )
        .unwrap();
        let live_dm = format!("{dm_dir}/ezr-poolaaaa-homebbbb-sess1111-ir-0");
        std::fs::write(&live_dm, b"").unwrap();

        // Even if a legacy persistent ledger had the rescue-session key imported & saved,
        // strip_rescue_sessions + restore_non_session_temporary_obligations scrubs it!
        persistent.mappings.insert(
            dead_key.clone(),
            MappingEntry {
                pool: "poolaaaa".into(),
                home_id: "homebbbb".into(),
                role: MappingRole::TemporaryRecovery,
                journal_mib: 8,
                count: 3,
            },
        );
        strip_rescue_sessions(&mut persistent);
        assert!(!persistent.mappings.contains_key(&dead_key));
        assert!(persistent.mappings.contains_key("p9:h9:rebuild-temp"));

        // 2. Simulate reboot: wipe /run rescue ledger and live device directories, then reconstruct TWICE!
        std::fs::remove_file(&live_dm).unwrap();
        let _ = std::fs::remove_file(format!("{base_dir}/rescue-ledger.json"));
        let mut prev = persistent.clone();
        // Inject stale key into `prev` to verify two reconstruction passes BOTH filter it out
        // while preserving unrelated `p9:h9:rebuild-temp`.
        prev.mappings.insert(
            dead_key.clone(),
            MappingEntry {
                pool: "poolaaaa".into(),
                home_id: "homebbbb".into(),
                role: MappingRole::TemporaryRecovery,
                journal_mib: 8,
                count: 3,
            },
        );
        for _ in 0..2 {
            let live = reconcile_host_rescue_ledger_in(&base_dir, &dm_dir, &md_dir).unwrap();
            assert!(live.is_empty());
            let mut next = AdmissionLedger::default();
            for (h, count) in [("h1", 4), ("h2", 4), ("h3", 4), ("h4", 3)] {
                next.admit_slices(
                    format!("p1:{h}:steady"),
                    MappingEntry {
                        pool: "p1".into(),
                        home_id: h.into(),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count,
                    },
                )
                .unwrap();
            }
            restore_non_session_temporary_obligations(&prev, &BTreeMap::new(), &mut next).unwrap();
            strip_rescue_sessions(&mut next);
            assert!(!next.mappings.contains_key(&dead_key));
            assert!(next.mappings.contains_key("p9:h9:rebuild-temp"));
            prev = next;
        }

        // 3. Fresh 3-slice rescue MUST succeed (15 steady + 1 unrelated temp + 3 fresh = 19 <= 20)!
        reserve_shared_rescue_slices_in(
            &base_dir,
            &dm_dir,
            &md_dir,
            &prev,
            "poolcccc:homedddd:rescue:sess2222".into(),
            MappingEntry {
                pool: "poolcccc".into(),
                home_id: "homedddd".into(),
                role: MappingRole::TemporaryRecovery,
                journal_mib: 8,
                count: 3,
            },
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn rescue_cli_killed_mid_open_retains_charge_until_live_resources_disappear_and_counts_in_steady()
     {
        let base_dir = format!("/tmp/enz-rescue-ledger-test-{}", std::process::id());
        let dm_dir = format!("{base_dir}/mapper");
        let md_dir = format!("{base_dir}/md");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&dm_dir).unwrap();
        std::fs::create_dir_all(&md_dir).unwrap();

        let mut base = AdmissionLedger::default();
        // 15 steady reservations across four homes (leaving 5 total slices under the 20-slice 8 MiB ceiling).
        for (h, count) in [("h1", 4), ("h2", 4), ("h3", 4), ("h4", 3)] {
            base.admit_slices(
                format!("p1:{h}:steady"),
                MappingEntry {
                    pool: "p1".into(),
                    home_id: h.into(),
                    role: MappingRole::Open,
                    journal_mib: 8,
                    count,
                },
            )
            .unwrap();
        }

        // Rescue 1 reserves BEFORE allocation; CLI is killed mid-open leaving live /dev/mapper/ezr-...
        let key1 = "poolaaaa:homebbbb:rescue:sess1111".to_owned();
        let entry1 = MappingEntry {
            pool: "poolaaaa".into(),
            home_id: "homebbbb".into(),
            role: MappingRole::TemporaryRecovery,
            journal_mib: 8,
            count: 3,
        };
        reserve_shared_rescue_slices_in(&base_dir, &dm_dir, &md_dir, &base, key1.clone(), entry1)
            .unwrap();
        let live_dm = format!("{dm_dir}/ezr-poolaaaa-homebbbb-sess1111-ir-0");
        std::fs::write(&live_dm, b"").unwrap();

        // Reconcile sees the surviving dm mapping -> retains the 3-slice charge!
        let live = reconcile_host_rescue_ledger_in(&base_dir, &dm_dir, &md_dir).unwrap();
        assert!(live.contains_key(&key1));

        // Second 3-slice rescue MUST be refused (15 + 3 + 3 = 21 > 20)!
        let entry2 = MappingEntry {
            pool: "poolcccc".into(),
            home_id: "homedddd".into(),
            role: MappingRole::TemporaryRecovery,
            journal_mib: 8,
            count: 3,
        };
        assert!(
            reserve_shared_rescue_slices_in(
                &base_dir,
                &dm_dir,
                &md_dir,
                &base,
                "poolcccc:homedddd:rescue:sess2222".into(),
                entry2.clone()
            )
            .is_err()
        );

        // Steady admission MUST also count the surviving rescue obligation (15 + 3 + 3 = 21 > 20)!
        let mut steady_check = base.clone();
        for (k, v) in &live {
            steady_check.mappings.insert(k.clone(), v.clone());
        }
        assert!(
            steady_check
                .admit_slices(
                    "poolxxxx:homexxxx:steady".into(),
                    MappingEntry {
                        pool: "poolxxxx".into(),
                        home_id: "homexxxx".into(),
                        role: MappingRole::Initialising,
                        journal_mib: 8,
                        count: 3,
                    }
                )
                .is_err()
        );

        // Once surviving kernel mapping disappears, reconcile prunes abandoned session and restores headroom.
        std::fs::remove_file(&live_dm).unwrap();
        let after = reconcile_host_rescue_ledger_in(&base_dir, &dm_dir, &md_dir).unwrap();
        assert!(after.is_empty());
        reserve_shared_rescue_slices_in(
            &base_dir,
            &dm_dir,
            &md_dir,
            &base,
            "poolcccc:homedddd:rescue:sess2222".into(),
            entry2,
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn quarantined_pool_live_mappings_and_incomplete_accounting_block_new_parity_spending() {
        let base_dir = format!("/tmp/enz-quar-live-test-{}", std::process::id());
        let dm_dir = format!("{base_dir}/mapper");
        let md_dir = format!("{base_dir}/md");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&dm_dir).unwrap();
        std::fs::create_dir_all(&md_dir).unwrap();

        let pool = "deadbeef000000000000000000000001";
        assert!(!pool_has_live_parity_mappings_in(pool, &dm_dir, &md_dir));
        let live_dm = format!("{dm_dir}/ezp-deadbeef-11111111-22222222");
        std::fs::write(&live_dm, b"").unwrap();
        assert!(pool_has_live_parity_mappings_in(pool, &dm_dir, &md_dir));

        let mut ledger = AdmissionLedger {
            accounting_incomplete: true,
            ..Default::default()
        };
        // Incomplete accounting blocks new steady parity spending while Safe remains unaffected.
        assert!(
            ledger
                .admit_slices(
                    "p2:h2:steady".into(),
                    MappingEntry {
                        pool: "p2".into(),
                        home_id: "h2".into(),
                        role: MappingRole::Initialising,
                        journal_mib: 8,
                        count: 3,
                    }
                )
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[test]
    fn cache_set_admission_is_host_wide_and_collision_safe() {
        assert_eq!(ram_limits(0), (300, 300));
        assert_eq!(ram_limits(1800), (300, 450));
        assert_eq!(ram_limits(4096), (512, 1024));
        assert_eq!(ram_limits(65536), (960, 16384));
        TEST_MEMORY_MIB.set(8192);
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        let add = |l: &mut AdmissionLedger, p: &str, h: &str| {
            l.admit_cache(
                format!("{p}:{h}:cache"),
                CacheAttachmentCharge {
                    pool: p.into(),
                    home_id: h.into(),
                    width: 1,
                    integrity_mappings: 0,
                    cache_blocks: 256,
                    journal_mib: 8,
                    origin_integrity_mappings: 0,
                    writeback: false,
                },
            )
        };
        add(&mut ledger, "aaaaaaaa1", "bbbbbbbb1").unwrap();
        assert!(add(&mut ledger, "aaaaaaaa2", "bbbbbbbb2").is_err());
        assert!(add(&mut ledger, "aaaaaaaa1", "bbbbbbbb1").is_err());
        add(&mut ledger, "aaaaaaaa1", "cccccccc2").unwrap();
        add(&mut ledger, "dddddddd1", "bbbbbbbb1").unwrap();
        add(&mut ledger, "eeeeeeee1", "bbbbbbbb1").unwrap();
        assert!(add(&mut ledger, "ffffffff1", "bbbbbbbb1").is_err());
        assert_eq!(ledger.budget().active_caches_used, 4);
    }

    #[test]
    fn ledger_reserves_recovery_slots_and_enforces_ram_and_home_caps() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        // At J=8 MiB: max=20, recovery_reserve=4 -> sellable=16.
        assert_eq!(ledger.budget().sellable_slices, 16);

        // Two pools competing for slices: pool A takes 12 (three 4-wide sets), pool B takes 4.
        for i in 0..3 {
            ledger
                .admit_slices(
                    format!("poolA:set{i}"),
                    MappingEntry {
                        pool: "poolA".into(),
                        home_id: format!("set{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: 4,
                    },
                )
                .unwrap();
        }
        // Pool B tries to take 4 -> hits 16 slices; projected RAM = (16+4)*13*1.15 = 299 MiB <= 300 MiB!
        ledger
            .admit_slices(
                "poolB:set0".into(),
                MappingEntry {
                    pool: "poolB".into(),
                    home_id: "set0".into(),
                    role: MappingRole::Promised,
                    journal_mib: 8,
                    count: 4,
                },
            )
            .unwrap();
        assert_eq!(ledger.budget().slices_available, 0);

        // Another steady slice must be refused so recovery slots stay available.
        assert!(
            ledger
                .admit_slices(
                    "poolB:set1".into(),
                    MappingEntry {
                        pool: "poolB".into(),
                        home_id: "set1".into(),
                        role: MappingRole::Promised,
                        journal_mib: 8,
                        count: 3,
                    },
                )
                .is_err()
        );

        // Temporary recovery overlays (4) STILL succeed at saturation!
        ledger
            .admit_slices(
                "poolA:rec0".into(),
                MappingEntry {
                    pool: "poolA".into(),
                    home_id: "set0".into(),
                    role: MappingRole::TemporaryRecovery,
                    journal_mib: 8,
                    count: 4,
                },
            )
            .unwrap();

        // Dedicated home cap is enforced independently.
        let mut homes = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        for i in 0..MAX_DEDICATED_HOMES {
            homes
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "poolA".into(),
                    home_id: format!("h{i}"),
                    folder_id: format!("f{i}"),
                })
                .unwrap();
        }
        assert!(
            homes
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "poolA".into(),
                    home_id: "overflow".into(),
                    folder_id: "foverflow".into(),
                })
                .is_err()
        );
    }

    #[test]
    fn four_mib_journal_allows_up_to_20_sellable_slices_within_300_mib() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 4,
            ..Default::default()
        };
        assert_eq!(ledger.budget().sellable_slices, 20);
        for i in 0..5 {
            ledger
                .admit_slices(
                    format!("pool:s{i}"),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 4,
                        count: 4,
                    },
                )
                .unwrap();
        }
        assert!(ledger.budget().estimated_ram_mib <= HOST_RAM_BUDGET_MIB);

        // Unsupported journal size (e.g. 64 MiB) must be rejected, never billed at 8 MiB rate.
        assert!(
            ledger
                .admit_slices(
                    "pool:badj".into(),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: "badj".into(),
                        role: MappingRole::TemporaryRecovery,
                        journal_mib: 64,
                        count: 1,
                    },
                )
                .is_err()
        );

        // TemporaryRecovery must also respect the 300 MiB RAM cap.
        let mut tight = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        for i in 0..3 {
            tight
                .admit_slices(
                    format!("pool:s{i}"),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: 4,
                    },
                )
                .unwrap();
        }
        // Adding 10 dedicated homes raises RAM close to the 300 MiB ceiling,
        // so admitting extra TemporaryRecovery slices beyond the reserve must be refused.
        for i in 0..8 {
            tight
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "pool".into(),
                    home_id: format!("dh{i}"),
                    folder_id: format!("df{i}"),
                })
                .unwrap();
        }
        assert!(
            tight
                .admit_slices(
                    "pool:rec-over".into(),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: "rec-over".into(),
                        role: MappingRole::TemporaryRecovery,
                        journal_mib: 8,
                        count: 8,
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn blocker_d_14_plus_3_import_is_refused_without_corrupting_existing_ledger() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        // Seed 14 steady 8 MiB slices (2x 4-wide + 2x 3-wide = 14 <= 16 sellable).
        for (i, cnt) in [(0, 4), (1, 4), (2, 3), (3, 3)] {
            ledger
                .admit_slices(
                    format!("healthy:s{i}:steady"),
                    MappingEntry {
                        pool: "healthy".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: cnt,
                    },
                )
                .unwrap();
        }
        ledger.pool_coverage.insert(
            "healthy".into(),
            PoolCoverage {
                decision_txid: "tx-healthy".into(),
                generation: 1,
                parity: vec![],
                dedicated_homes: vec![],
                fast_mirrors: vec![],
                cache_attachments: vec![],
            },
        );
        assert_eq!(ledger.steady_mappings(), 14);

        // Attempt to import a 3-slice parity set (14 + 3 = 17 > 16 sellable) -> MUST be refused!
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let m3 = super::super::tests::member(3);
        let imported = super::super::Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "imported".into(),
            members: vec![m1.clone(), m2.clone(), m3.clone()],
            retired: vec![],
            areas: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            parity_sets: vec![super::super::records::ParitySet {
                home_id: "0123456789abcdef0123456789abcdef".into(),
                md_uuid: "00000000:00000000:00000000:00000002".into(),
                fs_uuid: "00000000-0000-0000-0000-000000000088".into(),
                data_offset_sectors: 262_144,
                chunk_bytes: 128 << 10,
                member_bytes: 512 << 20,
                state: super::super::records::ParitySetState::Ready,
                policy: super::super::policy::LayoutPolicy {
                    recipe: super::super::policy::Recipe::Parity { p: 1 },
                    scope: super::super::policy::DiskScope::Exact {
                        members: std::collections::BTreeSet::from([
                            m1.records_guid.clone(),
                            m2.records_guid.clone(),
                            m3.records_guid.clone(),
                        ]),
                    },
                    media: super::super::policy::MediaFilter::Any,
                    cache: None,
                },
                members: [m1.records_guid, m2.records_guid, m3.records_guid]
                    .into_iter()
                    .enumerate()
                    .map(|(idx, g)| super::super::records::ParityMember {
                        absent: Default::default(),
                        member_guid: g,
                        lv_uuid: format!("lv-{idx}"),
                        dm_uuid: format!("dm-{idx}"),
                        provided_data_sectors: 1000,
                        sector_size: 4096,
                        tag_size: 4,
                        journal_size: 8 << 20,
                        verified: true,
                    })
                    .collect(),
                extra_tiers: vec![],
                ready: None,
                marks: None,
            }],
            folders: vec![],
        };
        assert!(
            ledger
                .admit_pool_layout("imported", "tx-imp", 1, &imported)
                .is_err()
        );
        // Existing healthy pool accounting must remain untouched.
        assert_eq!(ledger.steady_mappings(), 14);
        assert!(ledger.pool_coverage.contains_key("healthy"));
        assert!(!ledger.pool_coverage.contains_key("imported"));
    }

    #[test]
    fn degraded_restart_preserves_fast_mirror_charges_and_rejects_inconsistent_coverage() {
        let mut prev = AdmissionLedger::default();
        let home = "0123456789abcdef0123456789abcdef".to_owned();
        let key = format!("p1:{home}:fast-mirror");
        prev.admit_fast_mirror(
            key.clone(),
            FastMirrorCharge {
                pool: "p1".into(),
                home_id: home.clone(),
                integrity_mappings: 2,
                journal_mib: 8,
            },
        )
        .unwrap();
        let cov = PoolCoverage {
            decision_txid: "tx-fm-1".into(),
            generation: 2,
            parity: vec![],
            dedicated_homes: vec![home.clone()],
            fast_mirrors: vec![home.clone()],
            cache_attachments: vec![],
        };
        prev.pool_coverage.insert("p1".into(), cov.clone());

        // Degraded restart restores both FastMirror mappings (2) and dedicated home (1).
        let mut rebooted = AdmissionLedger::default();
        rebooted
            .restore_covered_pool_charges("p1", &prev, &cov)
            .unwrap();
        assert_eq!(rebooted.steady_mappings(), 2);
        assert_eq!(rebooted.dedicated_homes.len(), 1);
        assert!(rebooted.fast_mirrors.contains_key(&key));

        // Inconsistent coverage (FastMirror listed in cov but missing from prev.fast_mirrors) -> refused!
        let mut bad_prev = prev.clone();
        bad_prev.fast_mirrors.remove(&key);
        let mut rebooted_bad = AdmissionLedger::default();
        assert!(
            rebooted_bad
                .restore_covered_pool_charges("p1", &bad_prev, &cov)
                .is_err()
        );
    }

    #[test]
    fn quarantine_retains_live_fast_mirror_charges_until_verified_closed() {
        let dir = tempfile::tempdir().unwrap();
        let dm = dir.path().join("mapper");
        let md = dir.path().join("md");
        std::fs::create_dir_all(&dm).unwrap();
        std::fs::create_dir_all(&md).unwrap();

        let pool = "deadbeef1234567890abcdef12345678";
        let home = "0123456789abcdef0123456789abcdef";
        let fm_key = format!("{pool}:{home}:fast-mirror");
        let mut prev = AdmissionLedger::default();
        prev.admit_fast_mirror(
            fm_key.clone(),
            FastMirrorCharge {
                pool: pool.into(),
                home_id: home.into(),
                integrity_mappings: 2,
                journal_mib: 8,
            },
        )
        .unwrap();

        // Create a surviving live FastMirror dm-integrity mapper (`ezfm-deadbeef-...`).
        let live_dm = dm.join("ezfm-deadbeef-01234567-ssd");
        std::fs::write(&live_dm, b"").unwrap();

        // Even when `iso_ok == true`, surviving `ezfm-` device MUST retain FastMirror & dedicated-home charges!
        let mut quarantined = AdmissionLedger::default();
        retain_live_pool_charges_in(
            pool,
            true,
            true,
            &prev,
            dm.to_str().unwrap(),
            md.to_str().unwrap(),
            &mut quarantined,
        );
        assert!(quarantined.fast_mirrors.contains_key(&fm_key));
        assert!(quarantined.dedicated_homes.contains_key(home));
        assert_eq!(quarantined.steady_mappings(), 2);
        assert!(!quarantined.accounting_incomplete);

        // If prior accounting was unavailable while `ezfm-` is still live -> accounting_incomplete blocks new spending!
        let mut unknown = AdmissionLedger::default();
        retain_live_pool_charges_in(
            pool,
            true,
            false,
            &AdmissionLedger::default(),
            dm.to_str().unwrap(),
            md.to_str().unwrap(),
            &mut unknown,
        );
        assert!(unknown.accounting_incomplete);

        // Once the live `ezfm-` mapping is actually closed/removed, quarantine releases the charge.
        std::fs::remove_file(&live_dm).unwrap();
        let mut closed = AdmissionLedger::default();
        retain_live_pool_charges_in(
            pool,
            true,
            true,
            &prev,
            dm.to_str().unwrap(),
            md.to_str().unwrap(),
            &mut closed,
        );
        assert!(closed.fast_mirrors.is_empty());
        assert_eq!(closed.steady_mappings(), 0);
    }

    #[test]
    fn folders_that_exist_are_admitted_in_any_order() {
        let entry = |home: &str, count| MappingEntry {
            pool: "p1".into(),
            home_id: home.into(),
            role: MappingRole::Open,
            journal_mib: 8,
            count,
        };
        let mut ledger = AdmissionLedger {
            existing: true,
            ..Default::default()
        };
        ledger
            .admit_slices("p1:h1:steady".into(), entry("h1", 9))
            .unwrap();
        ledger
            .admit_slices("p1:h2:steady".into(), entry("h2", 4))
            .unwrap();
        ledger.existing = false;
        assert!(
            ledger
                .admit_slices("p1:h3:steady".into(), entry("h3", 3))
                .is_err()
        );
    }

    #[test]
    fn spanned_home_raises_effective_recovery_reserve_to_total_slices() {
        let mut ledger = AdmissionLedger::default();
        ledger
            .admit_slices(
                "p1:h1:tier0".into(),
                MappingEntry {
                    pool: "p1".into(),
                    home_id: "h1".into(),
                    role: MappingRole::Open,
                    journal_mib: 8,
                    count: 4,
                },
            )
            .unwrap();
        assert_eq!(ledger.effective_recovery_reserve(), 4);
        ledger
            .admit_slices(
                "p1:h1:expand-t1".into(),
                MappingEntry {
                    pool: "p1".into(),
                    home_id: "h1".into(),
                    role: MappingRole::Open,
                    journal_mib: 8,
                    count: 3,
                },
            )
            .unwrap();
        assert_eq!(ledger.effective_recovery_reserve(), 7);
    }

    #[test]
    fn grown_parity_storage_does_not_count_against_its_own_next_disk() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        let mut entry = MappingEntry {
            pool: "p1".into(),
            home_id: "h1".into(),
            role: MappingRole::Open,
            journal_mib: 8,
            count: 10,
        };
        ledger.mappings.insert("p1:h1:steady".into(), entry.clone());
        assert!(ledger.require_room(1, "").is_err());
        assert!(
            ledger
                .require_room_to_change("p1:h1:steady", 11, "")
                .is_ok()
        );
        entry.home_id = "h2".into();
        ledger.mappings.insert("p1:h2:steady".into(), entry);
        assert!(
            ledger
                .require_room_to_change("p1:h1:steady", 11, "")
                .is_err()
        );
    }
}
